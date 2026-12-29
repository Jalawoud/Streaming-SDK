//! Service request and reply semantics, including strict raw UTF-8 and the
//! lifetime of a reverse callback. All routes use private synthetic data.
use super::{Endpoint, Error, Result, Value, bytes, call, json, ok, parse, peer, read, write};
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex};
use streaming_host_sdk::{interfaces, state::worker::StateConnection};
use streaming_sdk::service;

// The trusted fixture verifies and dispatches these exact frames via the SDK
// state broker. Signed deployments use the production worker connection.
pub(super) struct Channel;

impl Read for Channel {
    fn read(&mut self, dest: &mut [u8]) -> io::Result<usize> {
        io::stdin().read(dest)
    }
}

impl Write for Channel {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        io::stdout().write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        io::stdout().flush()
    }
}

// Exercise the public Rust peer helpers with the owner forwarding exactly one
// approved request. Neither process receives a handle to the other process.
pub(super) fn rust_peer(provider: bool) -> Result<()> {
    use interfaces::{Method, worker};
    use streaming_host_sdk::{lifecycle::ProviderScope, logging::worker::logger};

    const DOUBLE: Method<i32, i32> = Method::new("example.rust", 1, 0, "double");
    if provider {
        let mut router = worker::Router::new(DOUBLE.interface, DOUBLE.major, 0);
        router
            .add(DOUBLE, |caller, value, decision| {
                assert_eq!(caller, "fixture.service");
                Ok(decision.fulfill(value * 2))
            })
            .unwrap();
        assert!(router.add(DOUBLE, |_, _, _| unreachable!()).is_err());
        let scope = ProviderScope::new(logger());
        worker::publish(router.descriptor().clone(), |request, decision| {
            router.dispatch(request, decision, &scope.context())
        })
        .unwrap();
    } else {
        let mut channel = Channel;
        let descriptor = worker::read_descriptor(&mut channel).unwrap();
        assert_eq!(descriptor.id, DOUBLE.interface);
        assert_eq!(descriptor.operations, ["double"]);
        let reply = worker::exchange(
            &mut channel,
            worker::Invocation {
                caller: "fixture.service".into(),
                operation: "double".into(),
                payload: worker::encode(&23).unwrap(),
            },
        )
        .unwrap();
        assert!(reply.decision.check_result(true).is_ok());
        let result = parse(reply.result.unwrap().as_bytes());
        assert_eq!(result, 46);
        write(result);
    }
    Ok(())
}

pub(super) fn services(client: &mut Endpoint, registered: bool) -> Result<()> {
    let requirement = json!({"id":"example.math","major":1,"min_minor":1});
    let request = |value: Value| json!({"interface":requirement,"operation":"inc","input":value});
    assert_eq!(
        call(client, "resolve", requirement.clone())?,
        json!({"Ok":{
            "id":"example.math","major":1,"minor":1,"operations":["inc"]
        }})
    );
    assert_eq!(
        call(client, "available", request(json!(3)))?,
        json!({"Ok":true})
    );
    assert_eq!(call(client, "call", request(json!(52)))?, json!({"Ok":53}));
    assert_eq!(
        call(client, "invoke_raw", request(json!(" 61 ")))?,
        json!({"Ok":"62"})
    );
    let mut missing = request(json!(7));
    missing["operation"] = json!("skip");
    assert_eq!(call(client, "call", missing)?, json!({"Err":"Denied"}));
    if registered {
        // The signed service advertises reported invocations. Do not infer
        // that support from the existence of an ordinary stdio connection.
        assert_eq!(
            call(client, "call_reported", request(json!(72)))?,
            json!({"Ok":ok(json!(73))})
        );
        assert_eq!(
            call(client, "invoke_reported_raw", request(json!("83")))?,
            json!({"Ok":ok(json!("84"))})
        );
    } else {
        let pipe = StateConnection::new(Channel);
        let offered = interfaces::Requirement::new("example.math", 1, 1);
        let reply = interfaces::call_reported::<i32, i32>(&pipe, &offered, "inc", &91).unwrap();
        assert_eq!(reply.result, Ok(92));
        assert!(reply.decision.check_result(true).is_ok());
        let hook = interfaces::extensions::HookRef::<i32, i32>::new("compute");
        let (sum, answers) = hook
            .fold_confirmed(&pipe, &31, 10, |total, answer, n| {
                assert_eq!(answer.interface, "example.math");
                total + n
            })
            .unwrap();
        assert_eq!((answers.len(), sum), (1, 42));
    }
    Ok(())
}

fn session(name: &str, data: &[u8]) -> Result<Vec<u8>> {
    match name {
        "session.prepare" => {
            assert!(service("example.math/1/skip", b"7").is_err());
            let response = service("example.math/1/inc", b"33")?;
            assert_eq!(response, b"34");
            Ok(bytes(ok(json!({"rumble_percent":parse(&response)}))))
        }
        "session.service/example.math/1/inc" | "session.invoke/example.math/1/inc" => {
            assert!(service("example.math/1/inc", b"4").is_err());
            Ok(bytes(json!(parse(data).as_i64().unwrap() + 1)))
        }
        _ => peer(name, data),
    }
}

pub(super) fn local() -> Result<()> {
    let stream = read();
    let entry = json!({"interface":"example.math","major":1,"operation":"inc"});
    let mut callbacks = Endpoint::open_with(
        "session",
        &bytes(json!({
            "services":[entry],"invoke":[entry]
        })),
        session,
    )?;
    let plan = call(&mut callbacks, "prepare", stream.clone())?;
    assert!(service("example.math/1/inc", b"4").is_err());
    assert!(callbacks.call("invoke/example.math/2/inc", b"7").is_err());
    let value = callbacks.call("invoke/example.math/1/inc", b"74")?;
    call(
        &mut callbacks,
        "event",
        json!({"stream":stream,"phase":"ended"}),
    )?;
    callbacks.close()?;

    let mut endpoint = Endpoint::open_with("interfaces", b"{}", |name, data| {
        if name == "worker.authorize" {
            let requested = parse(data);
            assert_eq!(requested["operation"], "inc");
            if requested["input"] == -1 {
                return Ok(bytes(Value::Null));
            }
            return Ok(bytes(json!({"caller":"builtin:hostapp"})));
        }
        peer(name, data)
    })?;
    let dispatch = |v: Value| {
        json!({
            "descriptor":{"id":"example.math","major":1,"minor":1,"client_crate":"fixture-math","operations":["inc"]},
            "operation":"inc","input":v
        })
    };
    assert!(call(&mut endpoint, "provider.dispatch", dispatch(json!(-1))).is_err());
    let typed = call(&mut endpoint, "provider.dispatch", dispatch(json!(17)))?;
    let exact = call(
        &mut endpoint,
        "provider.dispatch_exact",
        dispatch(json!(" 38 ")),
    )?;
    endpoint.close()?;
    write(
        json!({"plan":plan["result"]["Ok"]["rumble_percent"], "request":parse(&value),
                 "typed":typed, "exact":exact}),
    );
    Ok(())
}

pub(super) fn raw() -> Result<()> {
    let history = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&history);
    let mut endpoint =
        Endpoint::open_with("interfaces", br#"{"lifecycle":true}"#, move |name, data| {
            recorded.lock().unwrap().push(name.to_owned());
            match name {
                "worker.initialize" | "worker.cleanup" => {
                    assert_eq!(parse(data), Value::Null);
                    Ok(vec![])
                }
                "provider.call_raw" => {
                    let request = parse(data);
                    assert_eq!(request["caller"], "builtin:hostapp");
                    assert_eq!(request["operation"], "label");
                    let label = request["input"].as_str().unwrap();
                    Ok(bytes(ok(json!(format!("received:{label}")))))
                }
                _ => Err(Error::new(1, "unregistered provider method")),
            }
        })?;
    endpoint.call(
        "provider.serve_raw",
        &bytes(json!({
            "id":"example.raw","major":1,"minor":0,"operations":["label"]
        })),
    )?;
    endpoint.close()?;
    assert_eq!(
        *history.lock().unwrap(),
        ["worker.initialize", "provider.call_raw", "worker.cleanup"]
    );
    Ok(())
}
