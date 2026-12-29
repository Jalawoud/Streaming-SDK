//! One layer protocol, exercised through the Rust and stable ABI adapters.
//! Each successful process exit also confirms its cleanup callbacks ran once.
use super::{Arc, Endpoint, Mutex, Result, Value, bytes, json, ok, parse};
use streaming_host_sdk::interfaces::worker::layer;
use streaming_sdk::service;

fn descriptor() -> Value {
    json!({"id":"example.scale","major":1,"minor":0,"operations":["apply"]})
}

// Check the unscoped Rust convenience API with a separate layer process.
// A transparent relay must retain the exact decision, including its audit ID.
pub(super) fn exchange() -> Result<()> {
    use streaming_host_sdk::{
        interfaces::worker::{self, Invocation},
        logging::{FailureAction, Warning},
        outcome::Decision,
    };
    let mut channel = super::requests::Channel;
    assert_eq!(
        json!(worker::read_layer_descriptor(&mut channel).unwrap()),
        descriptor()
    );
    let request = Invocation {
        caller: "example.caller".into(),
        operation: "apply".into(),
        payload: "7".into(),
    };
    let reply = layer::exchange(&mut channel, request, |payload| {
        assert_eq!(payload, "7");
        Ok(worker::Reply {
            result: Ok(" 8 ".into()),
            decision: Decision::with_explanation(
                Warning::new(
                    "Using cached scale",
                    "No current sample",
                    "Returned the last scale",
                )
                .for_operation("example.scale", FailureAction::UseFallback)
                .with_audit_id(77),
            ),
        })
    })
    .unwrap()
    .unwrap();
    reply.decision.check_result(true).unwrap();
    let audit = reply.decision.explanation().unwrap().audit_id;
    assert_eq!(audit, Some(77));
    super::write(json!({"value":reply.result.unwrap(),"audit":audit}));
    Ok(())
}

fn sample(n: u32, raw: bool) -> Value {
    if raw {
        json!(format!("step:{n}\0語"))
    } else {
        json!(n)
    }
}

fn handle(name: &str, data: &[u8]) -> Result<Value> {
    let args = parse(data);
    match name {
        "worker.initialize" => {
            assert!(args.is_null());
            assert_eq!(service("worker.cancelled", b"")?, b"false");
            service("worker.defer_cleanup", br#""example.release""#)?;
            return Ok(Value::Null);
        }
        "worker.cleanup" => {
            assert!(service("worker.cancelled", b"").is_err());
            return Ok(Value::Null);
        }
        _ => {}
    }
    assert_eq!(args["caller"], "example.caller");
    assert_eq!(args["operation"], "apply");
    assert_eq!(service("worker.cancelled", b"")?, b"false");
    let raw = name.ends_with("_raw");
    let settled = |n| json!({"return":ok(sample(n, raw))});
    if matches!(name, "layer.after" | "layer.after_raw") {
        let output = &args["result"]["Ok"];
        if output == &if raw { sample(8, true) } else { json!(" 8 ") } {
            return Ok(json!("relay"));
        }
        assert_eq!(*output, if raw { sample(11, true) } else { json!(" 11 ") });
        return Ok(settled(22));
    }
    let input = &args["input"];
    if input == &sample(0, raw) {
        return Ok(settled(100));
    }
    let original = input == &sample(7, raw);
    if !original {
        assert_eq!(*input, sample(9, raw));
    }
    if name == "layer.handle" {
        let reply = if original {
            service("original", b"")?
        } else {
            service("forward", b"10")?
        };
        assert_eq!(parse(&reply), json!({"Ok": if original { 8 } else { 11 }}));
        assert!(service("original", b"").is_err());
        assert!(service("forward", b"13").is_err());
        return Ok(if original {
            json!("relay")
        } else {
            settled(22)
        });
    }
    assert!(matches!(name, "layer.before" | "layer.before_raw"));
    assert!(service("original", b"").is_err());
    Ok(if original {
        json!("original")
    } else {
        json!({"forward":sample(10, raw)})
    })
}

pub(super) fn serve(role: u8) -> Result<()> {
    if role == b'W' {
        layer::wrap(
            serde_json::from_value(descriptor()).unwrap(),
            |req, next, decision| {
                assert_eq!(req.caller, "example.caller");
                assert_eq!(req.operation, "apply");
                match req.decode::<u32>()? {
                    0 => decision.fulfill(Ok("100".into())),
                    7 => next.call(req.payload),
                    9 => {
                        assert_eq!(next.call("10".into())?, " 11 ");
                        decision.fulfill(Ok("22".into()))
                    }
                    _ => unreachable!(),
                }
            },
        )
        .unwrap();
        return Ok(());
    }
    let method = match role {
        b'A' => "layer.serve",
        b'B' => "layer.serve_method",
        b'F' => "layer.serve_raw",
        _ => unreachable!(),
    };
    let record = Arc::new(Mutex::new(Vec::new()));
    let log = record.clone();
    let mut api = Endpoint::open_with(
        "interfaces",
        br#"{"lifecycle":true}"#,
        move |name, input| {
            let output = handle(name, input)?;
            let key = if name == "worker.cleanup" && parse(input) == "example.release" {
                "release"
            } else {
                if name == "worker.cleanup" {
                    assert!(parse(input).is_null());
                }
                name.trim_end_matches("_raw")
            };
            log.lock().unwrap().push(key.to_owned());
            Ok(bytes(output))
        },
    )?;
    assert_eq!(api.call(method, &bytes(descriptor()))?, b"null");
    api.close()?;
    let mut expected = vec!["worker.initialize"];
    if role == b'B' {
        expected.extend(["layer.handle"; 3]);
    } else {
        expected.extend([
            "layer.before",
            "layer.before",
            "layer.after",
            "layer.before",
            "layer.after",
        ]);
    }
    expected.extend(["release", "worker.cleanup"]);
    assert_eq!(*record.lock().unwrap(), expected);
    assert!(service("original", b"").is_err());
    Ok(())
}
