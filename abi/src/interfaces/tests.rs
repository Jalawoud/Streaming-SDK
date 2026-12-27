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
        assert_eq!(
            crate::resources::service("worker.cancelled", b"")?,
            b"false"
        );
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
        &ProviderScope::new(logger()).context(),
        &peer,
        (&["read".into()], false),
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

#[test]
fn local_contracts_preserve_present_null_and_validate_routes() {
    let mut endpoint = open(b"{}", None).unwrap();
    let mut invoke =
        |method, input: Value| -> Result<Value> { parse(&endpoint.call(method, &json(input)?)?) };
    let interface = object!({"id":"example.api","major":1,"min_minor":2});
    let method = invoke(
        "hook.method",
        object!({"name":"sample","interface":interface,"operation":"run"}),
    )
    .unwrap();
    assert_eq!(invoke("method.validate", method).unwrap(), interface);
    assert!(
        invoke(
            "method.validate",
            object!({"interface":interface,"operation":"bad operation"})
        )
        .is_err()
    );
    assert_eq!(
        invoke("error.reason", object!("Denied")).unwrap(),
        InterfaceError::Denied.reason()
    );
    let mut answer = object!({"interface":"example.api","major":1,"operation":"run","reply":{"Ok":{"result":{"Ok":null},"decision":{"disposition":"Fulfilled"}}}});
    assert_eq!(
        invoke("hook.value", answer.clone()).unwrap(),
        object!({"present":true,"value":null})
    );
    answer["reply"]["Ok"]["decision"] = object!({});
    assert_eq!(
        invoke("hook.value", answer).unwrap(),
        object!({"present":false})
    );
}

#[test]
fn helper_scope_restored_after_callback_failure() {
    let id = [3_u8; 16];
    let peer = Peer::new(move |event, _| {
        assert_eq!(event, "scope.run");
        assert_eq!(json(worker::CallId::current())?, json(id)?);
        Err(Error::failed("helper failed"))
    });
    let mut endpoint = open(b"{}", Some(peer)).unwrap();
    assert!(endpoint.call("scope.run", &json(id).unwrap()).is_err());
    assert_eq!(endpoint.call("scope.current", b"").unwrap(), b"null");
}

#[test]
fn local_dispatch_requires_authorization_and_reuses_router_contract() {
    let peer = Peer::new(move |event, bytes| {
        let args: Value = parse(bytes)?;
        match event {
            "worker.authorize" if args["input"] == 41 => json(object!({"caller":"client"})),
            "worker.authorize" => json(()),
            "provider.call" => {
                assert_eq!(args["caller"], "client");
                assert_eq!(args["input"], 41);
                json(object!({"result":{"Ok":42},"decision":{"disposition":"Fulfilled"}}))
            }
            _ => unreachable!(),
        }
    });
    let mut endpoint = open(b"{}", Some(peer)).unwrap();
    let mut arg = object!({"descriptor":{"id":"acme.math","major":1,"minor":0,"operations":["inc"]},"operation":"inc","input":0});
    assert!(
        endpoint
            .call("provider.dispatch", &json(&arg).unwrap())
            .is_err()
    );
    arg["input"] = object!(41);
    let reply: Value = parse(
        &endpoint
            .call("provider.dispatch", &json(&arg).unwrap())
            .unwrap(),
    )
    .unwrap();
    assert_eq!(reply["Ok"]["result"]["Ok"], "42");
}

#[test]
fn observer_checks_typed_ack_and_preserves_bad_disposition_for_diagnosis() {
    use host::interfaces::capture_observer::INTERFACE;
    use std::io::{Cursor, Read};
    use std::sync::Mutex;
    let mut bytes = vec![];
    for frame in [
        object!({"protocol":"vibeshine.interfaces.v3","descriptor":{"id":INTERFACE,"major":1,"minor":0,"operations":["observe"]}}),
        object!({"result":{"Ok":"\"Busy\""},"decision":{"disposition":"Fulfilled"}}),
        object!({"result":{"Ok":"null"},"decision":{"disposition":"Fulfilled"}}),
    ] {
        let payload = json(frame).unwrap();
        bytes.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&payload);
    }
    let source = Mutex::new(Cursor::new(bytes));
    let peer = Peer::new(move |op, input| match op {
        "worker.read" => {
            let mut buf = vec![0; parse(input)?];
            let n = source.lock().unwrap().read(&mut buf)?;
            buf.truncate(n);
            Ok(buf)
        }
        "worker.write" | "worker.flush" => Ok(vec![]),
        "worker.authorize" => json(object!({"caller":"vibeshine-core"})),
        _ => unreachable!(),
    });
    let config = object!({"transport":{"interface":{"id":INTERFACE,"major":1,"min_minor":0},"layer":false,"scoped":false}});
    let mut endpoint = open(&json(config).unwrap(), Some(peer)).unwrap();
    let data =
        json(object!({"attempt":1,"source":{"connector":1},"event":{"stage":"before"}})).unwrap();
    let reply: Value = parse(&endpoint.call("observer.exchange_reported", &data).unwrap()).unwrap();
    assert!(reply["violation"].is_string());
    assert_eq!(reply["result"]["Err"], "Busy");
    assert_eq!(
        endpoint.call("observer.exchange", &data).unwrap(),
        br#"{"Ok":null}"#
    );
}

#[test]
fn cleanup_runs_after_failed_worker_initialization() {
    use std::sync::{Arc, Mutex};
    let events = Arc::new(Mutex::new(Vec::new()));
    let recorded = events.clone();
    let peer = Peer::new(move |event, _| {
        recorded.lock().unwrap().push(event.to_string());
        match event {
            "worker.initialize" => {
                assert_eq!(crate::resources::service("cancelled", b"")?, b"false");
                Err(Error::failed("partial setup"))
            }
            "worker.cleanup" => Ok(vec![]),
            _ => unreachable!(),
        }
    });
    let mut scope = ProviderScope::new(logger());
    assert!(initialize(&scope.context(), &peer).is_err());
    scope.finish();
    assert_eq!(
        *events.lock().unwrap(),
        ["worker.initialize", "worker.cleanup"]
    );
}

#[test]
fn raw_rpc_preserves_whitespace_and_rejects_oversized_payloads() {
    struct Echo;
    impl Services for Echo {
        fn resolve(&self, _: &Requirement) -> Reply<Descriptor> {
            unreachable!()
        }
        fn invoke(&self, r: &Requirement, op: &str, payload: &str) -> Reply<String> {
            assert_eq!(r.id, "example.math");
            assert_eq!(op, "echo");
            assert_eq!(payload, "[ 1 , 2 ]");
            Ok(payload.to_owned())
        }
    }
    let mut call = object!({"interface":{"id":"example.math","major":1,"min_minor":0},"operation":"echo","input":"[ 1 , 2 ]"});
    let reply = request(&Echo, "invoke_raw", &json(&call).unwrap()).unwrap();
    assert_eq!(parse::<Value>(&reply).unwrap()["Ok"], call["input"]);
    call["input"] = Value::String("x".repeat(host::interfaces::MAX_PAYLOAD + 1));
    assert!(request(&Echo, "invoke_raw", &json(&call).unwrap()).is_err());
    let mut endpoint = open(b"{}", None).unwrap();
    let payload: Value = parse(&endpoint.call("worker.encode", b"[1,2]").unwrap()).unwrap();
    let invocation = json(object!({"caller":"host","operation":"echo","payload":payload})).unwrap();
    assert_eq!(
        endpoint.call("worker.decode", &invocation).unwrap(),
        b"[1,2]"
    );
}

#[test]
fn initialization_keeps_worker_claims_and_unwinds_named_cleanup_before_retirement() {
    use crate::resources::service;
    use host::lifecycle::ResourceReuse;
    use std::sync::{Arc, Mutex};
    const KEY: &str = "interfaces.initialization.claim";
    let claim = || ResourceReuse::AfterRelease(KEY.into()).claim(&logger());
    for fail in [true, false] {
        let events = Arc::new(Mutex::new(Vec::new()));
        let captured = events.clone();
        let peer = Peer::new(move |method, input| match method {
            "worker.initialize" => {
                assert_eq!(service("cancelled", b"")?, b"false");
                assert_eq!(service("worker.cancelled", b"")?, b"false");
                service("worker.reserve", &json(object!({"after_release":KEY}))?)?;
                service("worker.defer_cleanup", br#""interface.first""#)?;
                service("worker.defer_cleanup", br#""interface.second""#)?;
                if fail {
                    Err(Error::failed("partial initialization"))
                } else {
                    json(())
                }
            }
            "worker.cleanup" => {
                captured
                    .lock()
                    .unwrap()
                    .push(parse::<Option<String>>(input)?);
                json(())
            }
            _ => unreachable!(),
        });
        let mut scope = ProviderScope::new(logger());
        assert_eq!(initialize(&scope.context(), &peer).is_err(), fail);
        if !fail {
            scope.started();
        }
        assert!(claim().is_err());
        assert!(service("worker.cancelled", b"").is_err());
        scope.finish();
        drop(scope);
        assert_eq!(
            *events.lock().unwrap(),
            [
                Some("interface.second".into()),
                Some("interface.first".into()),
                None
            ]
        );
        claim().unwrap().confirm_release();
    }
}
