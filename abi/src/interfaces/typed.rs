//! Runtime-named counterpart of the static typed layer adapter.
use super::*;
use host::interfaces::worker::layer::{Response, wrap_with_context};

pub(super) fn serve(d: Descriptor, peer: &Peer, lifecycle: bool) -> Result<()> {
    let operations = d.operations.clone();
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
                    &context,
                    &operations,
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
    context: &host::lifecycle::ProviderContext,
    operations: &[String],
    request: worker::Invocation,
    next: impl FnOnce(String) -> Reply<String>,
    decision: &mut Decision,
) -> Reply<String> {
    let logger = context.logger();
    // The worker transport carries the selected method. Never dispatch a
    // method outside the descriptor, even on a malformed host request.
    if !operations.contains(&request.operation) {
        let reason = InterfaceError::UnknownOperation;
        *decision = Decision::explained(
            logger,
            Warning::new(
                "Could not complete a typed interface call",
                reason.reason(),
                "The layer did not forward this operation.",
            )
            .for_operation("interface.layer", FailureAction::FailOperation),
        );
        return Err(reason);
    }
    let mut response = None;
    let mut forward = Some(next);
    let action = (|| -> Result<Action> {
        if request.payload.len() > host::interfaces::MAX_PAYLOAD {
            return Err(Error::invalid("invalid layer invocation"));
        }
        let input: Value = request.decode().map_err(Error::invalid)?;
        let args = object!({"caller":request.caller,"operation":request.operation,"input":input});
        let mut serve = crate::state::context::services(peer, context);
        let bytes = peer.invoke_scoped("layer.handle", &json(args)?, |method, input| {
            let payload = match method {
                "original" => request.payload.clone(),
                "forward" => worker::encode(&parse::<Value>(input)?).map_err(Error::invalid)?,
                _ => return serve(method, input),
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
    use host::lifecycle::ProviderScope;

    #[test]
    fn multiple_methods_share_a_layer_but_each_obeys_the_descriptor() {
        let peer = Peer::new(|op, bytes| {
            assert_eq!(op, "layer.handle");
            let args: Value = parse(bytes)?;
            assert_eq!(args["operation"], "second");
            assert_eq!(args["caller"], "client");
            assert_eq!(
                crate::resources::service("worker.cancelled", b"")?,
                b"false"
            );
            let value = crate::resources::service("forward", b"42")?;
            assert_eq!(crate::resources::service("worker.cancelled", b"")?, b"true");
            assert_eq!(value, br#"{"Ok":43}"#);
            json("relay")
        });
        let scope = ProviderScope::new(Logger::new(|_| Ok(())));
        let invoke = |operation: &str| {
            let request = worker::Invocation {
                caller: "client".into(),
                operation: operation.into(),
                payload: "1".into(),
            };
            Completion::run(|decision| {
                handle(
                    &peer,
                    &scope.context(),
                    &["first".into(), "second".into()],
                    request,
                    |bytes| {
                        assert_eq!(bytes, "42");
                        scope.stop_handle().cancel();
                        Ok(" 43 ".into())
                    },
                    decision,
                )
            })
        };
        let rejected = invoke("unknown");
        assert_eq!(rejected.result, Err(InterfaceError::UnknownOperation));
        rejected.decision.check_result(false).unwrap();
        let accepted = invoke("second");
        assert_eq!(accepted.result.unwrap(), " 43 ");
        assert_eq!(accepted.decision, Decision::default());
        assert!(crate::resources::service("worker.cancelled", b"").is_err());
    }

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
            &ProviderScope::new(Logger::new(|_| Ok(()))).context(),
            &["echo".into()],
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
