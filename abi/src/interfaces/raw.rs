//! Raw interface operations retain UTF-8 payloads, independent of JSON syntax.
use super::*;
use host::{interfaces::MAX_PAYLOAD, lifecycle::ProviderContext};

pub(super) fn payload(value: Value) -> Result<String> {
    match value {
        Value::String(text) if text.len() <= MAX_PAYLOAD => Ok(text),
        Value::String(_) => Err(Error::invalid(InterfaceError::LimitExceeded)),
        _ => Err(Error::invalid("expected UTF-8 payload string")),
    }
}
pub(super) fn serve(d: Descriptor, peer: &Peer, lifecycle: bool) -> std::io::Result<()> {
    let operations = d.operations.clone();
    worker::publish_with_context(d, move |context| {
        if lifecycle {
            initialize(&context, peer)?;
        }
        Ok(
            move |request: worker::Invocation, decision: &mut Decision| {
                invoke(peer, &context, &operations, request, decision)
            },
        )
    })
}
pub(super) fn invoke(
    peer: &Peer,
    context: &ProviderContext,
    operations: &[String],
    request: worker::Invocation,
    decision: &mut Decision,
) -> Reply<String> {
    let report = (|| -> Result<Report> {
        if !operations.contains(&request.operation) || request.payload.len() > MAX_PAYLOAD {
            return Err(Error::invalid("invalid raw operation"));
        }
        let args = object!({"caller":request.caller,"operation":request.operation,"input":request.payload});
        let report: Report = parse(&crate::state::context::run_named(
            peer,
            "provider.call_raw",
            &json(args)?,
            context,
        )?)?;
        if let Ok(value) = &report.result {
            payload(value.clone())?;
        }
        Ok(report)
    })();
    settle(context.logger(), decision, report)?
        .as_str()
        .map(str::to_owned)
        .ok_or(InterfaceError::InvalidPayload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use host::lifecycle::ProviderScope;
    use std::io::{Cursor, Read};
    use std::sync::{Arc, Mutex};

    #[test]
    fn raw_provider_preserves_text_and_scopes_services() {
        let scope = ProviderScope::new(Logger::new(|_| Ok(())));
        let peer = Peer::new(|event, input| {
            assert_eq!(event, "provider.call_raw");
            assert_eq!(
                crate::resources::service("worker.cancelled", b"")?,
                b"false"
            );
            let request: Value = parse(input)?;
            assert_eq!(request["input"], "σ\0  request\n");
            json(object!({"result":{"Ok":"\tplain text"},"decision":{"disposition":"Fulfilled"}}))
        });
        let mut decision = Decision::default();
        let run = |input: String, d: &mut Decision| {
            invoke(
                &peer,
                &scope.context(),
                &["run".into()],
                worker::Invocation {
                    caller: "app".into(),
                    operation: "run".into(),
                    payload: input,
                },
                d,
            )
        };
        assert!(run("a".repeat(MAX_PAYLOAD + 1), &mut decision).is_err());
        decision.check_result(false).unwrap();
        assert_eq!(
            run("σ\0  request\n".into(), &mut decision).unwrap(),
            "\tplain text"
        );
        decision.check_result(true).unwrap();
        assert!(crate::resources::service("worker.cancelled", b"").is_err());
    }

    #[test]
    fn layer_can_forward_non_json_and_relay_unchanged() {
        let peer = Peer::new(|event, input| {
            let args: Value = parse(input)?;
            assert_eq!(
                crate::resources::service("worker.cancelled", b"")?,
                b"false"
            );
            match event {
                "layer.before_raw" => {
                    assert_eq!(args["input"], "  plain");
                    json(object!({"forward":"Δ \n"}))
                }
                "layer.after_raw" => {
                    assert_eq!(args["result"]["Ok"], "done!");
                    json("relay")
                }
                _ => unreachable!(),
            }
        });
        let mut decision = Decision::default();
        let result = layer(
            &ProviderScope::new(Logger::new(|_| Ok(()))).context(),
            &peer,
            (&["inc".into()], true),
            worker::Invocation {
                caller: "verified".into(),
                operation: "inc".into(),
                payload: "  plain".into(),
            },
            |p| {
                assert_eq!(p, "Δ \n");
                Ok("done!".into())
            },
            &mut decision,
        )
        .unwrap();
        assert_eq!(result, "done!");
        assert_eq!(decision, Decision::default());
    }

    #[test]
    fn host_authorizes_exact_input_before_raw_layer_exchange() {
        let mut incoming = Vec::new();
        for frame in [
            object!({"protocol":"vibeshine.interface-layer.v3","descriptor":{"id":"acme.test","major":1,"minor":0,"operations":["read"]}}),
            object!({"Forward":"forward\nraw"}),
            object!("Relay"),
        ] {
            let data = json(frame).unwrap();
            incoming.extend_from_slice(&(data.len() as u32).to_be_bytes());
            incoming.extend_from_slice(&data);
        }
        let source = Mutex::new(Cursor::new(incoming));
        let writes = Arc::new(Mutex::new(Vec::new()));
        let sink = writes.clone();
        let peer = Peer::new(move |event, input| match event {
            "worker.read" => {
                let mut buf = vec![0; parse(input)?];
                let n = source.lock().unwrap().read(&mut buf)?;
                buf.truncate(n);
                Ok(buf)
            }
            "worker.write" => {
                sink.lock().unwrap().extend_from_slice(input);
                Ok(vec![])
            }
            "worker.flush" => Ok(vec![]),
            "worker.authorize" => {
                let args: Value = parse(input)?;
                assert_eq!(args["raw"], true);
                if args["input"] == "\tplain" {
                    json(object!({"caller":"verified"}))
                } else {
                    json(())
                }
            }
            "worker.forward" => {
                let args: Value = parse(input)?;
                assert_eq!(args["caller"], "verified");
                assert_eq!(args["operation"], "read");
                assert_eq!(args["input"], "forward\nraw");
                json(
                    object!({"Ok":{"result":{"Ok":"plain response  "},"decision":{"disposition":"Fulfilled"}}}),
                )
            }
            _ => unreachable!(),
        });
        let mut ep=open(br#"{"transport":{"interface":{"id":"acme.test","major":1,"min_minor":0},"layer":true,"scoped":false}}"#,Some(peer)).unwrap();
        assert!(
            ep.call(
                "worker.exchange_raw",
                br#"{"operation":"read","input":"deny"}"#
            )
            .is_err()
        );
        assert!(writes.lock().unwrap().is_empty());
        let response = ep
            .call(
                "worker.exchange_raw",
                br#"{"operation":"read","input":"\tplain"}"#,
            )
            .unwrap();
        assert_eq!(
            parse::<Value>(&response).unwrap()["Ok"]["result"]["Ok"],
            "plain response  "
        );
        let data = writes.lock().unwrap();
        let n = u32::from_be_bytes(data[..4].try_into().unwrap()) as usize;
        assert_eq!(
            parse::<worker::Invocation>(&data[4..4 + n])
                .unwrap()
                .payload,
            "\tplain"
        );
    }

    #[test]
    fn exact_dispatch_preserves_provider_error_and_cleanup() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let out = events.clone();
        let peer = Peer::new(move |event, _| {
            out.lock().unwrap().push(event.to_owned());
            match event {
                "worker.authorize" => json(object!({"caller":"app"})),
                "provider.call" => {
                    crate::resources::service("worker.defer_cleanup", br#""op.cleanup""#)?;
                    let warning = Warning::new("Service busy", "No capacity", "Call skipped")
                        .for_operation("test.call", FailureAction::FailOperation);
                    json(Report {
                        result: Err(InterfaceError::Busy),
                        decision: Decision::with_explanation(warning),
                    })
                }
                "worker.cleanup" => json(()),
                _ => unreachable!(),
            }
        });
        let mut ep = open(b"{}", Some(peer)).unwrap();
        let result=ep.call("provider.dispatch_exact",br#"{"descriptor":{"id":"acme.math","major":1,"minor":0,"operations":["add"]},"operation":"add","input":"[ 1 ]"}"#).unwrap();
        let completion: worker::Reply = parse(&result).unwrap();
        assert_eq!(completion.result, Err(InterfaceError::Busy));
        completion.decision.check_result(false).unwrap();
        assert_eq!(
            *events.lock().unwrap(),
            ["worker.authorize", "provider.call", "worker.cleanup"]
        );
    }
}
