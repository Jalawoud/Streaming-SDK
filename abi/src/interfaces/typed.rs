//! Runtime-named counterpart of the static typed layer adapter.
use super::*;
use host::interfaces::worker::layer::{Response, wrap_with_context};

pub(super) fn serve(d: Descriptor, peer: &Peer, lifecycle: bool) -> Result<()> {
    let [operation] = d.operations.as_slice() else {
        return Err(Error::invalid("expected a single operation"));
    };
    let operation = operation.clone();
    wrap_with_context(d, move |context| {
        if lifecycle {
            initialize(&context, peer)?;
        }
        Ok(
            move |request: worker::Invocation,
                  next: host::hooks::Next<'_, String, Reply<String>>,
                  decision: &mut Decision| {
                handle(
                    peer,
                    context.logger(),
                    &operation,
                    request,
                    |bytes| next.call(bytes),
                    decision,
                )
            },
        )
    })?;
    Ok(())
}

fn handle(
    peer: &Peer,
    logger: &Logger,
    operation: &str,
    request: worker::Invocation,
    next: impl FnOnce(String) -> Reply<String>,
    decision: &mut Decision,
) -> Reply<String> {
    let mut response = None;
    let mut forward = Some(next);
    let action = (|| -> Result<Action> {
        if request.operation != operation || request.payload.len() > host::interfaces::MAX_PAYLOAD {
            return Err(Error::invalid("invalid layer invocation"));
        }
        let input: Value = request.decode().map_err(Error::invalid)?;
        let args = object!({"caller":request.caller,"operation":operation,"input":input});
        let bytes = peer.invoke_scoped("layer.handle", &json(args)?, |method, input| {
            let payload = match method {
                "original" => request.payload.clone(),
                "forward" => worker::encode(&parse::<Value>(input)?).map_err(Error::invalid)?,
                _ => return Err(Error::unsupported()),
            };
            let next = forward
                .take()
                .ok_or_else(|| Error::invalid("already forwarded"))?;
            let original = next(payload);
            let typed = original.as_ref().map_err(|e| *e).and_then(|raw| {
                serde_json::from_str::<Value>(raw)
                    .map(Response::new)
                    .map_err(|_| InterfaceError::InvalidPayload)
            });
            let result = json(typed.as_ref().map(Response::value))?;
            if matches!(typed, Err(InterfaceError::InvalidPayload)) && original.is_ok() {
                return Err(Error::invalid("invalid downstream response"));
            }
            response = Some(original);
            Ok(result)
        })?;
        parse(&bytes)
    })();
    let invalid = |decision: &mut Decision| {
        settle(
            logger,
            decision,
            Err(Error::invalid("invalid typed layer action")),
        )
        .and_then(|v| worker::encode(&v))
    };
    match (action, response) {
        (Ok(Action::Relay), Some(original)) => original,
        (Ok(Action::Return(report)), _) => {
            let reply = Response::new(settle(logger, decision, Ok(report))?);
            worker::encode(&reply.into_value()).or_else(|_| invalid(decision))
        }
        _ => invalid(decision),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn continuation_is_single_use_and_relay_keeps_original_encoding() {
        let peer = Peer::new(|op, _| {
            assert_eq!(op, "layer.handle");
            let result = crate::resources::service("original", b"")?;
            assert_eq!(result, br#"{"Ok":[1]}"#);
            assert!(crate::resources::service("forward", b"42").is_err());
            json("relay")
        });
        let mut decision = Decision::default();
        let request = worker::Invocation {
            caller: "client".into(),
            operation: "echo".into(),
            payload: "[ 0 ]".into(),
        };
        let result = handle(
            &peer,
            &Logger::new(|_| Ok(())),
            "echo",
            request,
            |input| {
                assert_eq!(input, "[ 0 ]");
                Ok("[ 1 ]".to_owned())
            },
            &mut decision,
        )
        .unwrap();
        assert_eq!(result, "[ 1 ]");
        assert_eq!(decision, Decision::default());
        assert!(crate::resources::service("original", b"").is_err());
    }
}
