//! The next result stays private until the decorator has either forwarded it
//! or supplied a checked, independent decision for the replacement outcome.
use super::*;

type Outcome = ProviderResult<Option<Bytes>>;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Forward,
    Deliver,
    Idle,
    Fail,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    result: Action,
    decision: Option<Decision>,
    cause_code: Option<i32>,
}

fn inspect(outcome: &Outcome) -> Result<Bytes> {
    let header = match outcome {
        Ok(Some(_)) => json!({"result":"deliver"}),
        Ok(None) => json!({"result":"idle"}),
        Err(error) => {
            json!({"result":"fail","cause_code":error.downcast_ref::<Error>().map_or(-1,|e|e.code)})
        }
    };
    let mut data = json(header)?;
    data.push(b'\n');
    if let Ok(Some(bytes)) = outcome {
        data.extend_from_slice(bytes)
    }
    Ok(data)
}

fn interpret(
    reply: &[u8],
    forwarded: Option<Outcome>,
    d: &mut Decision,
    logger: &Logger,
) -> Result<Outcome> {
    let n = reply
        .iter()
        .position(|c| *c == b'\n')
        .ok_or_else(|| Error::invalid("missing result delimiter"))?;
    if n > 4096 {
        return Err(Error::invalid("oversized result header"));
    }
    let Reply {
        result,
        decision,
        cause_code,
    } = parse(&reply[..n])?;
    let payload = &reply[n + 1..];
    if !matches!(result, Action::Deliver) && !payload.is_empty()
        || !matches!(result, Action::Fail) && cause_code.is_some()
    {
        return Err(Error::invalid("unexpected result payload or cause"));
    }
    if matches!(result, Action::Forward) {
        if decision.is_some() {
            return Err(Error::invalid("forward must inherit its decision"));
        }
        return forwarded.ok_or_else(|| Error::invalid("no continuation result"));
    }
    let outcome = match result {
        Action::Deliver => Ok(Some(payload.to_vec())),
        Action::Idle => Ok(None),
        Action::Fail => {
            let code = cause_code.unwrap_or(-1);
            if code >= 0 {
                return Err(Error::invalid("expected negative failure code"));
            }
            Err(Box::new(Error {
                code,
                message: "decorator failed".into(),
            }) as host::stream::ProviderError)
        }
        Action::Forward => unreachable!(),
    };
    // The SDK reconciles a pending decision with an unchanged downstream
    // disposition. A recovery or other delivery change needs an explanation.
    let same = forwarded.as_ref().is_some_and(|prior| {
        prior.as_ref().ok().map(Option::is_some) == outcome.as_ref().ok().map(Option::is_some)
    });
    if decision.is_none() && same {
        return Ok(outcome);
    }
    let decision = decision.ok_or_else(|| Error::invalid("missing operation decision"))?;
    decision
        .check_result(outcome.is_ok())
        .map_err(Error::invalid)?;
    if forwarded.is_some() && !same && decision.explanation().is_none() {
        return Err(Error::invalid("changed result requires an explanation"));
    }
    if let Some(w) = decision.explanation() {
        let _ = logger.record_warning(w.clone());
    }
    *d = decision;
    Ok(outcome)
}

pub(super) fn invoke(
    peer: &Peer,
    method: &str,
    input: &[u8],
    owner: Option<&Resource>,
    logger: &Logger,
    d: &mut Decision,
    next: impl FnOnce(&[u8]) -> Outcome,
) -> Outcome {
    let mut next = Some(next);
    let mut forwarded = None;
    let view = owner.map(|pin| View::new("item", pin.kind(), pin.address(), pin.len()));
    let reply = peer.invoke_with(method, input, view.as_slice(), |method, bytes| {
        if method != "operation.next" {
            return Err(Error::unsupported());
        }
        let call = next
            .take()
            .ok_or_else(|| Error::invalid("continuation already consumed"))?;
        let value = call(bytes);
        let response = inspect(&value);
        forwarded = Some(value);
        response
    });
    match reply.and_then(|data| interpret(&data, forwarded, d, logger)) {
        Ok(outcome) => outcome,
        Err(_) => {
            *d = Decision::explained(
                logger,
                Warning::new(
                    "Host decorator could not complete the operation",
                    "The callback failed or supplied an invalid outcome",
                    "Discard this item and retire the decorator",
                )
                .for_operation("operation.call", FailureAction::FailOperation),
            );
            Err("invalid around callback".into())
        }
    }
}

/// Opt-in application factory. Only the selected owner enters this closure.
/// SDK retirement cancels the context before running the deferred release.
pub(super) fn open_owner(
    peer: Peer,
    id: &str,
    session: &Session,
    context: &host::lifecycle::ProviderContext,
) -> ProviderResult<impl FnMut(&mut Item, &mut Decision) -> ProviderResult<bool> + use<>> {
    let cancelled = context.cancellation();
    let query = move |method: &str, input: &[u8]| match method {
        "operation.cancelled" if input.is_empty() => json(cancelled.is_cancelled()),
        _ => Err(Error::unsupported()),
    };
    session.start(&peer, &format!("operation.{id}.open"), None, context)?;
    let stop = peer.clone();
    let close = format!("operation.{id}.close");
    let check = query.clone();
    context.defer_cleanup(move || {
        stop.invoke_scoped(&close, b"", check)
            .map(|_| ())
            .map_err(|_| host::lifecycle::CleanupFailure::new("operation owner close failed"))
    });
    let call = format!("operation.{id}.owner");
    let logger = context.logger().clone();
    Ok(move |item: &mut Item, d: &mut Decision| {
        let view = item
            .resource
            .as_ref()
            .map(|r| View::new("item", r.kind(), r.address(), r.len()));
        let result = peer
            .invoke_with(&call, &item.data, view.as_slice(), query.clone())
            .and_then(|data| interpret(&data, None, d, &logger));
        match result {
            Ok(Ok(Some(data))) => {
                item.data = data;
                Ok(true)
            }
            Ok(Ok(None)) => Ok(false),
            Ok(Err(error)) => Err(error),
            Err(error) => {
                *d = Decision::explained(
                    &logger,
                    Warning::new(
                        "Application operation failed",
                        "The selected owner failed or returned an invalid decision",
                        "Discard this item and let the host choose recovery",
                    )
                    .for_operation("operation.call", FailureAction::FailOperation),
                );
                Err(error.into())
            }
        }
    })
}
