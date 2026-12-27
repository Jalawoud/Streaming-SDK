use super::*;
use host::outcome::contract::{self, Effect, Scenario};
use serde_json::{Value, json};
use std::{
    num::NonZeroUsize,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

mod media;
mod native;

fn info() -> Value {
    json!(stream_info(&vs::Stream {
        session_id: 12,
        generation: 42,
        width: 3,
        height: 2,
        fps: 60,
        audio: true,
        ..Default::default()
    }))
}

fn control(endpoint: &mut dyn Endpoint, method: &str, input: &[u8]) -> Value {
    parse(&endpoint.call(method, input).unwrap()).unwrap()
}

fn packet(header: Value, body: &[u8]) -> Vec<u8> {
    let mut data = json(header).unwrap();
    data.push(b'\n');
    data.extend_from_slice(body);
    data
}

fn unpack(packet: &[u8]) -> (Value, &[u8]) {
    let (header, bytes) = split(packet).unwrap();
    (parse(header).unwrap(), bytes)
}

fn attached(config: Value, peer: Peer) -> Box<dyn Endpoint> {
    let mut endpoint = crate::open("portable", &json(config).unwrap(), Some(peer)).unwrap();
    let startup = control(&mut *endpoint, "attach", &[]);
    assert_eq!(startup["result"]["action"], "fulfilled");
    assert!(startup["rollback"].is_null());
    endpoint
}

fn fulfilled(value: Value) -> Result<Vec<u8>> {
    json(json!({"action":"fulfilled","value":value}))
}

#[test]
fn outcomes_survive_dropped_diagnostics_and_recover_on_the_same_instance() {
    use Scenario::*;
    let reply = Arc::new(Mutex::new(Value::Null));
    let next = reply.clone();
    let warnings = Arc::new(Mutex::new(Vec::new()));
    let dropped = warnings.clone();
    let mut endpoint = Portable {
        instance: None,
        config: Config::default(),
        retired: false,
        peer: Some(Peer::new(move |method, _| match method {
            "portable.prepare" => json(&*next.lock().unwrap()),
            "portable.close" => fulfilled(Value::Null),
            _ => Err(Error::unsupported()),
        })),
        logger: Logger::new(move |failure| {
            dropped.lock().unwrap().push(failure.clone());
            Err(std::io::ErrorKind::BrokenPipe.into())
        }),
    };
    control(&mut endpoint, "attach", &[]);
    let get_plan = json(json!({"stream":info()})).unwrap();
    let cause = json!({"reason":"Busy","effect":"Use another provider","audit_id":17});
    let plan = json!({"rumble_percent":0,"invert_right_y":false});
    contract::verify(|scenario| {
        *reply.lock().unwrap() = match scenario {
            Fulfilled | Recovery => json!({"action":"fulfilled","value":plan}),
            Idle => json!({"action":"fulfilled","value":{}}),
            ExplainedFallback => json!({"action":"fallback","value":plan,"diagnostic":cause}),
            Failed => json!({"action":"failure","status":ffi::VS_BUSY,"diagnostic":cause}),
            Unanswered => json!({}),
            UnexplainedFallback => {
                json!({"action":"fallback","value":plan,"diagnostic":{"audit_id":17}})
            }
            ContradictoryDisposition => json!({"action":"failure","status":0,"diagnostic":cause}),
        };
        let out = control(&mut endpoint, "prepare", &get_plan);
        let warning = warnings.lock().unwrap().pop();
        let violation = out["status"] == ffi::VS_CONTRACT;
        if out["action"] == "fulfilled" {
            assert!(warning.is_none());
        } else {
            let warning = warning.unwrap();
            assert_eq!(warning.operation, "portable.prepare");
            if !matches!(scenario, Unanswered) {
                assert_eq!(out["diagnostic"]["audit_id"], 17);
                assert_eq!(warning.audit_id, Some(17));
            }
        }
        let effect = match out["action"].as_str().unwrap() {
            "fallback" => Effect::Fallback,
            "failure" => {
                assert!(out.get("value").is_none());
                Effect::Failed
            }
            "fulfilled" if out["value"]["rumble_percent"] == 0 => {
                assert_eq!(out["value"]["invert_right_y"], false);
                Effect::Delivered
            }
            "fulfilled" => Effect::Idle,
            _ => panic!("unexpected decision"),
        };
        (effect, violation)
    });
    for invalid in [
        json!({"action":"degraded","value":{"stick_deadzone":65535},"diagnostic":cause}),
        json!({"action":"fallback","value":{},"diagnostic":{"reason":"unsafe\ntext","effect":"skip","audit_id":17}}),
    ] {
        *reply.lock().unwrap() = invalid;
        let out = control(&mut endpoint, "prepare", &get_plan);
        assert_eq!(out["status"], ffi::VS_CONTRACT);
        assert_eq!(out["diagnostic"]["audit_id"], 17);
        assert!(!out.to_string().contains("unsafe"));
    }
}

#[test]
fn service_and_plugin_calls_are_granted_independently_and_never_retried() {
    let grant = json!({"interface":"host.service","major":1,"operation":"get"});
    let mut call = grant.clone();
    call["capacity"] = json!(2);
    let message = packet(call.clone(), &[0, 255]);
    let request = message.clone();
    let mut other = call.clone();
    other["major"] = json!(2);
    let denied = packet(other, &[]);
    let count = Arc::new(AtomicUsize::new(0));
    let called = count.clone();
    let peer = Peer::new(move |method, data| match method {
        "portable.prepare" | "portable.event" => {
            let args: Value = parse(data)?;
            assert_eq!(args["stream"], info());
            if args["services"] == true {
                assert!(service("another.operation", &request).is_err());
                let refusal = service("portable.invoke", &denied)?;
                assert_eq!(unpack(&refusal).0["status"], ffi::VS_DENIED);
                let response = service("portable.invoke", &request)?;
                let (decision, bytes) = unpack(&response);
                assert_eq!(decision["action"], "degraded");
                assert_eq!(decision["diagnostic"]["audit_id"], 90);
                assert_eq!(bytes, &[33, 0]);
            } else {
                assert!(service("portable.invoke", &request).is_err());
            }
            if method == "portable.event" {
                assert_eq!(args["phase"], ffi::VS_APP_RUNNING);
                fulfilled(Value::Null)
            } else {
                fulfilled(json!({"rumble_percent":20}))
            }
        }
        "portable.service" | "portable.invoke" => {
            assert!(service("portable.invoke", &request).is_err());
            called.fetch_add(1, Ordering::SeqCst);
            assert_eq!(unpack(data).1, &[0, 255]);
            Ok(packet(
                json!({"action":"degraded","value":2,
                "diagnostic":{"reason":"Device changed","effect":"Reply shortened","audit_id":90}}),
                &[33, 0],
            ))
        }
        "portable.close" => {
            assert!(service("portable.invoke", &request).is_err());
            json(json!({"action":"failure","status":ffi::VS_FAILED,
                  "diagnostic":{"reason":"Cleanup incomplete","effect":"Continue shutdown","audit_id":91}}))
        }
        _ => Err(Error::unsupported()),
    });
    let mut endpoint = attached(
        json!({
            "services":[grant], "invoke":[{"interface":"plugin","major":1,"operation":"get"}],
        }),
        peer,
    );
    let endpoint = &mut *endpoint;
    assert!(endpoint.call("attach", &[]).is_err());
    assert_eq!(control(endpoint, "capabilities", &[])["observe"], false);
    for services in [false, true] {
        let prepare = json(json!({"stream":info(),"services":services})).unwrap();
        let event =
            json(json!({"stream":info(),"services":services,"phase":ffi::VS_APP_RUNNING})).unwrap();
        assert_eq!(
            control(endpoint, "prepare", &prepare)["value"]["rumble_percent"],
            20
        );
        assert_eq!(control(endpoint, "event", &event)["action"], "fulfilled");
    }
    assert!(service("portable.invoke", &message).is_err());
    assert_eq!(
        unpack(&endpoint.call("invoke", &message).unwrap()).0["status"],
        ffi::VS_DENIED
    );
    call["interface"] = json!("plugin");
    for (capacity, status) in [
        (1, ffi::VS_CONTRACT),
        (ffi::VS_MAX_BYTES + 1, ffi::VS_LIMIT),
    ] {
        call["capacity"] = json!(capacity);
        let result = endpoint
            .call("invoke", &packet(call.clone(), &[0, 255]))
            .unwrap();
        let (header, body) = unpack(&result);
        assert_eq!(header["status"], status);
        assert!(body.is_empty());
        if status == ffi::VS_CONTRACT {
            assert_eq!(header["diagnostic"]["audit_id"], 90);
        }
    }
    call["capacity"] = json!(2);
    let result = endpoint.call("invoke", &packet(call, &[0, 255])).unwrap();
    assert_eq!(unpack(&result).1, &[33, 0]);
    assert_eq!(count.load(Ordering::SeqCst), 4);
    assert_eq!(
        control(endpoint, "close", &[])["diagnostic"]["audit_id"],
        91
    );
    assert!(endpoint.call("close", &[]).is_err());
    assert!(endpoint.call("attach", &[]).is_err());
    assert!(endpoint.call("capabilities", &[]).is_err());
}

#[test]
fn invalid_grants_do_not_enable_methods() {
    assert!(
        open(
            br#"{"invoke":[{"interface":"bad/service","operation":"test","major":1}]}"#,
            None
        )
        .is_err()
    );
    assert!(
        open(
            br#"{"services":[{"interface":"service","operation":"test","major":1}]}"#,
            None
        )
        .is_err()
    );
    let mut e = attached(
        json!({}),
        Peer::new(|m, _| {
            assert_eq!(m, "portable.close");
            fulfilled(Value::Null)
        }),
    );
    let request = json(json!({"stream":info(),"services":true})).unwrap();
    assert_eq!(e.call("prepare", &request).unwrap_err().code, 3);
    assert_eq!(e.call("observe_native", b"{}").unwrap_err().code, 3);
    let request = packet(
        json!({"stream":info(),"media":{"kind":"opus","sequence":1,"timestamp_ns":1}}),
        &[0],
    );
    assert_eq!(e.call("observe", &request).unwrap_err().code, 3);
    assert_eq!(control(&mut *e, "close", &[])["action"], "fulfilled");
}
