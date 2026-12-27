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

/// Only a domain-aware callback knows whether a successfully encoded reply
/// reports a refusal. The observation is local and never changes worker frames.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Callback {
    result: Reply<Value>,
    decision: Decision,
    #[serde(default, deserialize_with = "observation")]
    pub(super) observed_success: Option<bool>,
}

// An omitted observation keeps the existing contract. Explicit null is invalid.
fn observation<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> std::result::Result<Option<bool>, D::Error> {
    bool::deserialize(input).map(Some)
}

impl Callback {
    pub(super) fn report(self) -> Report {
        Report {
            result: self.result,
            decision: self.decision,
        }
    }

    pub(super) fn finish(self, logger: &Logger, decision: &mut Decision) -> Reply<String> {
        let reply = match self.result {
            Ok(value) => payload(value).map(Ok),
            Err(error) => Ok(Err(error)),
        };
        let report = reply.map(|result| Completion {
            result,
            decision: self.decision,
        });
        settle_observed(logger, decision, report, self.observed_success)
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
    let report = (|| -> Result<Callback> {
        if !operations.contains(&request.operation) || request.payload.len() > MAX_PAYLOAD {
            return Err(Error::invalid("invalid raw operation"));
        }
        let args = object!({"caller":request.caller,"operation":request.operation,"input":request.payload});
        parse(&crate::state::context::run_named(
            peer,
            "provider.call_raw",
            &json(args)?,
            context,
        )?)
    })();
    match report {
        Ok(callback) => callback.finish(context.logger(), decision),
        Err(error) => settle_observed(context.logger(), decision, Err(error), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use host::lifecycle::ProviderScope;
    use std::io::{Cursor, Read};
    use std::sync::{Arc, Mutex};

    // The shared scenarios run through the actual callback, including a
    // diagnostic sink which has already gone away.
    #[test]
    fn raw_domain_failure_keeps_its_reply_and_explanation() {
        use host::outcome::contract::{self, Effect, Scenario::*};
        let scope = ProviderScope::new(Logger::new(|_| Err(std::io::ErrorKind::BrokenPipe.into())));
        contract::verify(|scenario| {
            let peer = Peer::new(move |_, _| {
                let warning = |action| {
                    Decision::with_explanation(
                        Warning::new(
                            "Operation changed",
                            "Item unavailable",
                            "No item was released",
                        )
                        .for_operation("item.release", action)
                        .with_audit_id(91),
                    )
                };
                let (value, decision) = match scenario {
                    Failed => ("false", warning(FailureAction::FailOperation)),
                    Idle => ("", Decision::fulfilled()),
                    Unanswered => ("true", Decision::default()),
                    ExplainedFallback => ("fallback", warning(FailureAction::UseFallback)),
                    UnexplainedFallback => ("fallback", Decision::default()),
                    ContradictoryDisposition => ("true", warning(FailureAction::FailOperation)),
                    Fulfilled | Recovery => ("true", Decision::fulfilled()),
                };
                json(
                    object!({"result":{"Ok":value},"decision":decision,"observed_success":value != "false"}),
                )
            });
            let mut decision = Decision::default();
            let result = invoke(
                &peer,
                &scope.context(),
                &["release".into()],
                worker::Invocation {
                    caller: "app".into(),
                    operation: "release".into(),
                    payload: "7".into(),
                },
                &mut decision,
            );
            let rejected = decision
                .explanation()
                .is_some_and(|w| w.operation == "interface.callback");
            let effect = match result.as_deref() {
                Ok("true") => Effect::Delivered,
                Ok("") => Effect::Idle,
                Ok("fallback") => Effect::Fallback,
                Ok("false") => {
                    decision.check_result(false).unwrap();
                    assert_eq!(decision.explanation().unwrap().audit_id, Some(91));
                    Effect::Failed
                }
                Err(InterfaceError::ProviderFailed) => Effect::Failed,
                _ => panic!("unexpected raw result"),
            };
            (effect, rejected)
        });
    }

    #[test]
    fn raw_layers_require_consistent_explicit_domain_outcomes() {
        let failure = Decision::with_explanation(
            Warning::new(
                "Release failed",
                "Unknown handle",
                "No display was released",
            )
            .for_operation("display.release", FailureAction::FailOperation),
        );
        let reply = object!({"observed_success":false, "result":{"Ok":"status=denied"}, "decision":failure});
        let run = |reply: Value, raw: bool, after: bool| {
            let peer = Peer::new(move |method, _| {
                if after && method == "layer.before_raw" {
                    return json("original");
                }
                json(object!({"return":reply}))
            });
            let mut decision = Decision::default();
            let result = layer(
                &ProviderScope::new(Logger::new(|_| Ok(()))).context(),
                &peer,
                (&["release".into()], raw),
                worker::Invocation {
                    caller: "app".into(),
                    operation: "release".into(),
                    payload: "7".into(),
                },
                |_| {
                    assert!(after);
                    Ok("unchanged".into())
                },
                &mut decision,
            );
            (result, decision)
        };
        for after in [false, true] {
            let (result, decision) = run(reply.clone(), true, after);
            assert_eq!(result.unwrap(), "status=denied");
            assert_eq!(decision, failure);
        }
        assert_eq!(
            run(reply.clone(), false, false).0,
            Err(InterfaceError::ProviderFailed)
        );
        for invalid in [
            object!({"result":{"Ok":"false"},"decision":failure}),
            object!({"result":{"Ok":"false"},"decision":failure,"observed_success":true}),
            object!({"result":{"Ok":"false"},"decision":{"disposition":"Fulfilled"},"observed_success":false}),
            object!({"result":{"Ok":"false"},"decision":{"disposition":{"Changed":"FailOperation"}},"observed_success":false}),
            object!({"result":{"Err":"Denied"},"decision":{"disposition":"Fulfilled"},"observed_success":true}),
            object!({"result":{"Ok":"true"},"decision":{"disposition":"Fulfilled"},"observed_success":null}),
        ] {
            let (result, decision) = run(invalid, true, false);
            assert_eq!(result, Err(InterfaceError::ProviderFailed));
            assert_eq!(
                decision.explanation().unwrap().operation,
                "interface.callback"
            );
        }
    }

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
