use super::*;

fn call(endpoint: &mut dyn Endpoint, method: &str, input: Value) -> Value {
    parse(&endpoint.call(method, &json(input).unwrap()).unwrap()).unwrap()
}

#[test]
fn observation_cannot_veto_and_incomplete_inventory_cannot_reject() {
    let mut endpoint = open(b"{}", None).unwrap();
    let e = &mut *endpoint;
    let condition = object!({"reason":"ENCODER_NO_VIABLE_BACKEND"});
    call(e, "report", condition.clone());
    let assess = |e: &mut dyn Endpoint, complete: bool, candidates: Value| {
        call(e,"assess",object!({"condition":condition,"evidence":{"fallbacks":{"complete":complete,"candidates":candidates}}}))["decision"].clone()
    };
    assert_eq!(assess(e, false, object!([])), "needs_evidence");
    assert_eq!(
        assess(e, true, object!([{"name":"sw","status":"untested"}])),
        "needs_evidence"
    );
    assert_eq!(
        assess(e, true, object!([{"name":"sw","status":"available"}])),
        object!({"use_fallback":"sw"})
    );
    assert_eq!(call(e, "enforcement", Value::Null), Value::Null);
    assert_eq!(
        assess(
            e,
            true,
            object!([{"name":"sw","status":{"failed":"no device"}}])
        ),
        "reject"
    );
    assert_eq!(assess(e, true, object!([])), "already_enforced");
    let audit = call(e, "audit", Value::Null);
    assert_eq!(
        audit[4]["audit_id"],
        call(e, "enforcement", Value::Null)["action"]["audit_id"]
    );
}

#[test]
fn audit_before_enforcement_and_delivery_recovery() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let copy = seen.clone();
    let peer = Peer::new(move |method, bytes| {
        let value: Value = parse(bytes)?;
        let mut seen = copy.lock().unwrap();
        seen.push((method.to_owned(), value["audit_id"].clone()));
        if seen.len() == 1 {
            return Err(Error::failed("offline"));
        }
        Ok(vec![])
    });
    let mut endpoint = open(br#"{"session":true,"publish_audit":true}"#, Some(peer)).unwrap();
    let e = &mut *endpoint;
    assert!(
        e.call(
            "report",
            br#"{"reason":"AUTH_INVALID","evidence":"verified_security_violation"}"#
        )
        .is_err()
    );
    call(e, "report", object!({"reason":"AUTH_INVALID"}));
    assert_eq!(call(e, "delivery_failures", Value::Null), 1);
    let termination = call(e, "withdraw", Value::Null);
    assert_eq!(termination["decision"], "terminate");
    assert_eq!(
        call(e, "settle", Value::Null)["audit_id"],
        termination["audit_id"]
    );
    assert_eq!(
        call(e, "withdraw", Value::Null)["decision"],
        "needs_evidence"
    );
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen[1],
        ("admission.audit".into(), termination["audit_id"].clone())
    );
    assert_eq!(
        seen[2],
        ("admission.enforce".into(), termination["audit_id"].clone())
    );
    assert_eq!(seen.len(), 4);
}

#[test]
fn host_catalog_and_deadlines() {
    let mut endpoint = open(br#"{"deadline_ms":60000}"#, None).unwrap();
    let e = &mut *endpoint;
    assert_eq!(
        call(e, "driver.inspect", object!("fake"))["state"],
        "unregistered"
    );
    assert_eq!(
        call(e, "driver.linux_module", object!("linux.module.foo")),
        "foo"
    );
    assert_eq!(call(e, "driver.available", object!([])), true);
    let condition = object!({"reason":"STREAM_PREPARATION_DEADLINE_EXCEEDED"});
    assert_eq!(
        call(
            e,
            "assess",
            object!({"condition":condition,"evidence":"deadline"})
        )["decision"],
        "needs_evidence"
    );
    assert!(
        e.call(
            "assess",
            br#"{"condition":{"reason":"unknown"},"evidence":"observation"}"#
        )
        .is_err()
    );
    assert_eq!(call(e, "audit", Value::Null).as_array().unwrap().len(), 1);
}

#[test]
fn governed_exchange_preserves_single_use_and_delivery_order() {
    use std::{
        io::{Read, Write},
        net::{Shutdown, TcpStream},
        sync::atomic::{AtomicUsize, Ordering},
    };
    let seen = Arc::new(AtomicUsize::new(0));
    let step = seen.clone();
    let mut payload = Vec::new();
    payload.extend_from_slice(b"OPTIONS * RTSP/1.0\r\nCSeq: 5\r\n\r\n");
    let wire = payload.clone();
    let pending = Mutex::new(Vec::new());
    let peer = Peer::new(move |method, bytes| match method {
        "admission.grants" => {
            json(object!({"bind":"127.0.0.1:0","peers":["127.0.0.1"],"purpose":"preview"}))
        }
        "admission.begin" => Ok(Vec::new()),
        "admission.open" => {
            let mut b = pending.lock().unwrap();
            b.extend_from_slice(bytes);
            if *b == wire {
                Ok(b.clone())
            } else {
                Ok(Vec::new())
            }
        }
        "admission.prepare" => {
            let req: Value = parse(bytes)?;
            json(match step.fetch_add(1, Ordering::Relaxed) {
                0 => {
                    assert_eq!(req["cseq"], 5);
                    object!({"op":"begin","stage":"capture"})
                }
                1 => {
                    assert_eq!(req["result"], true);
                    object!({"op":"advance","stage":"encoder"})
                }
                2 => object!({"op":"single_use","stage":"application"}),
                3 => object!({"op":"retire"}),
                4 => object!({"op":"begin","stage":"capture"}),
                5 => {
                    assert_eq!(req["result"], false);
                    object!({"op":"reply","body":[97],"after_write":true})
                }
                _ => panic!(),
            })
        }
        "admission.seal" => Ok(bytes.to_vec()),
        "admission.written" => {
            assert_eq!(step.fetch_add(1, Ordering::Relaxed), 6);
            Ok(vec![])
        }
        _ => panic!("unexpected callback"),
    });
    let mut endpoint = open(br#"{"plugin":"fixture"}"#, Some(peer)).unwrap();
    let e = &mut *endpoint;
    let bound = call(e, "exchange.listen", Value::Null);
    let mut client = TcpStream::connect(bound["local"].as_str().unwrap()).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    client.write_all(&payload).unwrap();
    client.shutdown(Shutdown::Write).unwrap();
    assert_eq!(call(e, "exchange.serve", Value::Null)["status"], "served");
    let mut data = String::new();
    client.read_to_string(&mut data).unwrap();
    assert!(data.starts_with("RTSP/1.0 200 OK\r\nCSeq: 5\r\n"));
    assert!(data.ends_with("\r\n\r\na"));
    assert_eq!(seen.load(Ordering::Relaxed), 7);
    assert_eq!(call(e, "exchange.close", Value::Null), true);
}

#[test]
fn failed_codec_does_not_fabricate_an_authenticated_violation() {
    use std::{
        io::Write,
        net::{Shutdown, TcpStream},
    };
    let peer = Peer::new(|method, _| match method {
        "admission.grants" => {
            json(object!({"bind":"127.0.0.1:0","peers":["127.0.0.1"],"purpose":"preview"}))
        }
        "admission.begin" => Ok(Vec::new()),
        "admission.open" => Err(Error::failed("codec unavailable")),
        _ => panic!("unexpected callback"),
    });
    let mut endpoint = open(br#"{"plugin":"fixture"}"#, Some(peer)).unwrap();
    let e = &mut *endpoint;
    let bound = call(e, "exchange.listen", Value::Null);
    let mut client = TcpStream::connect(bound["local"].as_str().unwrap()).unwrap();
    client.write_all(b"data").unwrap();
    client.shutdown(Shutdown::Write).unwrap();
    let reply = call(e, "exchange.serve", Value::Null);
    assert_eq!(reply["status"], "io");
    let events = call(e, "audit", Value::Null);
    let event = events.as_array().unwrap().last().unwrap();
    assert_eq!(event["audit_id"], reply["audit_id"]);
    assert_eq!(event["decision"], "continue");
    assert_eq!(event["reason"], "PLUGIN_NETWORK_IO_FAILED");
}
