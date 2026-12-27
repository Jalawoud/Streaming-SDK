use super::*;
use host::interfaces::extensions::{EVENTS, HOOKS};
use host::lifecycle::ProviderScope;
use host::outcome::{
    Disposition,
    contract::{self, Effect, Scenario},
};
use std::io;

fn logger() -> Logger {
    Logger::new(|_| Err(io::ErrorKind::BrokenPipe.into()))
}

#[test]
fn router_preserves_valid_outcomes_despite_lost_logs_and_rejects_conflicts() {
    let descriptor = Descriptor {
        id: "acme.test".into(),
        major: 1,
        minor: 0,
        client_crate: None,
        operations: vec!["compute".into()],
    };
    let scope = ProviderScope::new(logger());
    contract::verify(|scenario| {
        use Scenario::*;
        let peer = Peer::new(move |method, input| {
            assert_eq!(method, "provider.call");
            assert_eq!(
                parse::<Value>(input)?,
                object!({"caller":"acme.client","operation":"compute","input":1})
            );
            let explained = |action| {
                Decision::with_explanation(
                    Warning::new(
                        "Provider issue",
                        "No data available",
                        "Using the configured response",
                    )
                    .for_operation("acme.compute", action),
                )
            };
            let result = match scenario {
                Idle => Ok(Value::Null),
                Failed | ContradictoryDisposition => Err(InterfaceError::ProviderFailed),
                ExplainedFallback | UnexplainedFallback => Ok(object!(0)),
                _ => Ok(object!(5)),
            };
            let decision = match scenario {
                Unanswered | UnexplainedFallback => Decision::default(),
                ExplainedFallback => explained(FailureAction::UseFallback),
                Failed => explained(FailureAction::FailOperation),
                _ => Decision::fulfilled(),
            };
            json(Report { result, decision })
        });
        let mut r = router(&descriptor, &peer).unwrap();
        let reply = r
            .dispatch_reported(
                worker::Invocation {
                    caller: "acme.client".into(),
                    operation: "compute".into(),
                    payload: "1".into(),
                },
                &scope.context(),
            )
            .unwrap();
        let ignored = reply
            .decision
            .explanation()
            .is_some_and(|w| w.operation == "interface.callback");
        let effect = match reply.result.as_deref() {
            Ok("5") => Effect::Delivered,
            Ok("null") => Effect::Idle,
            Ok("0") => Effect::Fallback,
            Err(_) => Effect::Failed,
            _ => panic!("unexpected value"),
        };
        (effect, ignored)
    });
}

#[test]
fn layer_forwards_exact_bytes_and_relays_once() {
    let request = worker::Invocation {
        caller: "app".into(),
        operation: "read".into(),
        payload: "[ 0 ]".into(),
    };
    let peer = Peer::new(|method, arg| {
        let v: Value = parse(arg)?;
        assert_eq!(v["caller"], "app");
        match method {
            "layer.before" => json("original"),
            "layer.after" => {
                assert_eq!(v["result"]["Ok"], "[ 1 ]");
                json("relay")
            }
            _ => panic!(),
        }
    });
    let mut decision = Decision::default();
    let out = layer(
        &logger(),
        &peer,
        &["read".into()],
        request,
        |payload| {
            assert_eq!(payload, "[ 0 ]");
            Ok("[ 1 ]".to_owned())
        },
        &mut decision,
    )
    .unwrap();
    assert_eq!(out, "[ 1 ]");
    assert_eq!(decision.disposition(), Disposition::Pending);
}

struct Broker;
impl Services for Broker {
    fn resolve(&self, _: &Requirement) -> Reply<Descriptor> {
        Err(InterfaceError::Denied)
    }
    fn invoke(&self, r: &Requirement, op: &str, payload: &str) -> Reply<String> {
        assert_eq!(r.major, 1);
        match (r.id.as_str(), op) {
            (HOOKS, "notice") => {
                assert_eq!(
                    serde_json::from_str::<Value>(payload).unwrap(),
                    object!({"mode":"chain","payload":"42"})
                );
                Ok("[]".into())
            }
            (EVENTS, "read.notice") => {
                assert_eq!(payload, "2");
                Ok(r#"{"sequence":5,"publisher":"test","payload":"invalid json"}"#.into())
            }
            _ => Err(InterfaceError::Denied),
        }
    }
}
#[test]
fn sdk_methods_propagate_denials_and_advance_through_bad_events() {
    let invoke = |method, input: Value| -> Value {
        parse(&request(&Broker, method, &json(input).unwrap()).unwrap()).unwrap()
    };
    assert_eq!(
        invoke(
            "call",
            object!({"interface":{"id":"test","major":1,"min_minor":0},"operation":"no"})
        ),
        object!({"Err":"Denied"})
    );
    assert_eq!(
        invoke("hook.chain", object!({"name":"notice","input":42})),
        object!({"Ok":[]})
    );
    assert_eq!(
        invoke("topic.next", object!({"name":"notice","after":2})),
        object!({"after":5,"result":{"Err":"InvalidPayload"}})
    );
}

#[test]
fn trusted_host_rejects_before_writing_and_binds_identity_to_chosen_channel() {
    use std::io::Read;
    use std::sync::{Arc, Mutex};
    let mut incoming = Vec::new();
    for value in [
        object!({"protocol":"vibeshine.interfaces.v3","descriptor":{"id":"acme.test","major":1,"minor":1,"operations":["compute"]}}),
        object!({"result":{"Ok":"42"},"decision":{"disposition":"Fulfilled"}}),
    ] {
        let bytes = json(value).unwrap();
        incoming.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        incoming.extend_from_slice(&bytes);
    }
    let source = Mutex::new(io::Cursor::new(incoming));
    let sink = Arc::new(Mutex::new(Vec::new()));
    let written = sink.clone();
    let peer = Peer::new(move |method, data| match method {
        "worker.read" => {
            let mut buf = vec![0; parse(data)?];
            let n = source.lock().unwrap().read(&mut buf)?;
            buf.truncate(n);
            Ok(buf)
        }
        "worker.write" => {
            written.lock().unwrap().extend_from_slice(data);
            Ok(vec![])
        }
        "worker.flush" => Ok(vec![]),
        "worker.authorize" => {
            let args: Value = parse(data)?;
            if args["input"] == 41 {
                json(object!({"caller":"authorized"}))
            } else {
                json(())
            }
        }
        _ => panic!(),
    });
    let config = object!({"transport":{"interface":{"id":"acme.test","major":1,"min_minor":0},"layer":false,"scoped":false}});
    let mut endpoint = open(&json(config).unwrap(), Some(peer)).unwrap();
    assert!(
        endpoint
            .call("worker.exchange", br#"{"operation":"compute","input":1}"#)
            .is_err()
    );
    assert!(sink.lock().unwrap().is_empty());
    let answer = endpoint
        .call("worker.exchange", br#"{"operation":"compute","input":41}"#)
        .unwrap();
    let frame = sink.lock().unwrap();
    let invocation: worker::Invocation = parse(&frame[4..]).unwrap();
    assert_eq!(invocation.caller, "authorized");
    assert_eq!(invocation.payload, "41");
    assert_eq!(parse::<Value>(&answer).unwrap()["Ok"]["result"]["Ok"], "42");
}
