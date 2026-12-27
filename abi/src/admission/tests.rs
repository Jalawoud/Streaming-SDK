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

#[test]
fn emergency_logger_preserves_origin_and_audit_before_dispatch() {
    let messages = Arc::new(Mutex::new(Vec::new()));
    let sink = messages.clone();
    let peer = Peer::new(move |method, bytes| {
        sink.lock()
            .unwrap()
            .push((method.to_owned(), parse::<Value>(bytes)?));
        if method == "admission.audit" {
            return Err(Error::failed("private recorder detail"));
        }
        Ok(Vec::new())
    });
    assert!(open(br#"{"emergency_callback":true}"#, None).is_err());
    let mut e = open(br#"{"publish_audit":true,"emergency_callback":true,"component":"control","plugin":"example","capacity":1}"#, Some(peer)).unwrap();
    let id = call(&mut *e, "target", Value::Null);
    assert_eq!(id["kind"], "request");
    let receipt = call(
        &mut *e,
        "assess",
        object!({"condition":{"reason":"AUTH_INVALID"},"evidence":"verified_security_violation"}),
    );
    assert_eq!(receipt["decision"], "reject");
    let events = messages.lock().unwrap();
    assert_eq!(events.len(), 3);
    assert_eq!(events[0].0, "admission.audit");
    assert_eq!(events[1].0, "admission.emergency");
    assert_eq!(events[1].1["event"], events[0].1);
    assert_eq!(events[1].1["error"], "admission audit callback failed");
    assert_eq!(events[2].0, "admission.enforce");
    assert_eq!(events[2].1["audit_id"], receipt["audit_id"]);
    assert_eq!(events[2].1["target"], id);
    assert_eq!(events[0].1["plugin"], "example");
    assert_eq!(events[0].1["component"], "control");
    drop(events);
    call(&mut *e, "report", object!({"reason":"HDR_UNAVAILABLE"}));
    let journal = call(&mut *e, "audit", Value::Null);
    assert_eq!(journal.as_array().unwrap().len(), 1);
    assert_eq!(journal[0]["reason"], "HDR_UNAVAILABLE");
}

#[test]
fn only_host_supplies_deadlines_and_network_evidence() {
    let condition = object!({"reason":"STREAM_PREPARATION_DEADLINE_EXCEEDED"});
    for invalid in [
        object!({"condition":condition,"evidence":"deadline"}),
        object!({"condition":condition,"evidence":{"deadline":0}}),
        object!({"condition":condition,"evidence":"observation","deadline":0}),
        object!({"condition":condition,"evidence":{"plugin_network":"grant_missing"}}),
        object!({"condition":condition,"evidence":{"fallbacks":{"complete":true,"candidates":[{"name":"unsafe\nname","status":"untested"}]}}}),
    ] {
        assert!(assessment(&json(invalid).unwrap(), None).is_err());
    }
    let now = Instant::now();
    let (condition, evidence) = assessment(
        &json(object!({"condition":condition,"evidence":"deadline"})).unwrap(),
        Some(now),
    )
    .unwrap();
    assert_eq!(
        condition.reason,
        ReasonCode::StreamPreparationDeadlineExceeded
    );
    assert_eq!(
        evidence,
        HostEvidence::PreparationDeadline {
            deadline: now,
            pending: None
        }
    );
}

#[test]
fn host_receives_driver_diagnostic_and_failure_cannot_flip_eligibility() {
    assert!(open(br#"{"diagnostic_callback":true}"#, None).is_err());
    let logs = Arc::new(Mutex::new(Vec::new()));
    let copy = logs.clone();
    let peer = Peer::new(move |method, bytes| {
        assert_eq!(method, "admission.diagnostic");
        let mut v = copy.lock().unwrap();
        v.push(parse::<Value>(bytes)?);
        if v.len() == 1 {
            return Err(Error::failed("logger unavailable"));
        }
        Ok(Vec::new())
    });
    let mut admission = open(br#"{"diagnostic_callback":true}"#, Some(peer)).unwrap();
    let required = object!([{"id":"test.unknown","requirement":"required"}]);
    let optional = object!([{"id":"test.unknown","requirement":"optional"}]);
    assert_eq!(call(&mut *admission, "driver.available", required), false);
    assert_eq!(call(&mut *admission, "driver.available", optional), true);
    let logs = logs.lock().unwrap();
    assert_eq!(logs.len(), 2);
    for item in &*logs {
        assert_eq!(item["operation"], "driver.dependencies");
    }
    assert_ne!(logs[0]["action"], logs[1]["action"]);
}

#[test]
fn network_shared_authority_rejects_substituted_grants_and_records_denial() {
    let wrong = Peer::new(|_, _| json(object!({"plugin":"other"})));
    let config = br#"{"plugin":"fixture"}"#;
    let mut unbound = open(config, Some(wrong)).unwrap();
    assert!(unbound.call("network.open", b"").is_err());
    let granted = Peer::new(|method, _| {
        assert_eq!(method, "network.grants");
        json(object!({"plugin":"fixture"}))
    });
    let mut endpoint = open(config, Some(granted)).unwrap();
    let e = &mut *endpoint;
    assert!(e.share("network").is_err());
    e.call("network.open", b"").unwrap();
    assert!(e.call("network.call", b"audit\n").is_err());
    let request = b"connect_udp\n{\"address\":\"127.0.0.1:9\",\"purpose\":\"Preview\"}";
    let denial: Value = parse(&e.call("network.call", request).unwrap()).unwrap();
    assert_eq!(denial["status"], "denied");
    let audit = call(e, "audit", Value::Null);
    assert_eq!(audit[0]["plugin"], "fixture");
    assert_eq!(audit[0]["audit_id"], denial["audit_id"]);
    assert_eq!(audit[0]["reason"], denial["reason"]);
    assert_eq!(
        audit[0]["evidence"]["endpoint"],
        object!({"operation":"connect_udp","peer":"127.0.0.1:9"})
    );
    assert_eq!(audit[0]["evidence"]["purpose"], "Preview");
    assert_eq!(call(e, "network.close", Value::Null), true);
    assert!(e.call("network.call", request).is_err());
}

#[test]
fn shared_session_keeps_one_gate_origin_and_receipt_across_threads() {
    let plain = open(b"{}", None).unwrap();
    assert!(plain.share("session").is_err());
    let (tx, rx) = std::sync::mpsc::channel();
    let peer = Peer::new(move |name, data| {
        assert_eq!(name, "admission.enforce");
        tx.send(parse::<Value>(data)?).unwrap();
        Ok(Vec::new())
    });
    let mut initial = open(br#"{"plugin":"stream","session":true}"#, Some(peer)).unwrap();
    let target = call(&mut *initial, "target", Value::Null);
    let shared_session = initial.share("session").unwrap();
    let mut other = with_shared(std::slice::from_ref(&shared_session), || {
        assert!(open(br#"{"plugin":"wrong"}"#, None).is_err());
        assert!(open(b"{}", Some(Peer::new(|_, _| unreachable!()))).is_err());
        open(b"{}", None).unwrap()
    });
    assert!(other.call("assess", b"{}").is_err());
    assert!(other.share("network").is_err());
    drop(initial);
    let receipt = std::thread::spawn(move || {
        let mut bound = with_shared(&[shared_session], || open(b"{}", None).unwrap());
        call(&mut *bound, "withdraw", Value::Null)
    })
    .join()
    .unwrap();
    let action = rx.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(action["target"], target);
    assert_eq!(action["audit_id"], receipt["audit_id"]);
    assert_eq!(call(&mut *other, "settle", Value::Null), action);
    assert_eq!(
        call(&mut *other, "audit", Value::Null)[0]["plugin"],
        "stream"
    );
    assert_eq!(
        call(&mut *other, "withdraw", Value::Null)["decision"],
        "needs_evidence"
    );
    assert!(rx.try_recv().is_err());
}

#[test]
fn shared_session_does_not_wait_for_its_own_recorder() {
    let slot = Arc::new(Mutex::new(None));
    let session = slot.clone();
    let peer = Peer::new(move |method, _| {
        if method == "admission.audit" {
            let shared_session = session.lock().unwrap().take().unwrap();
            let mut e = with_shared(&[shared_session], || open(b"{}", None).unwrap());
            for method in ["withdraw", "settle"] {
                assert_eq!(e.call(method, b"").unwrap_err().code, 4);
            }
        }
        Ok(Vec::new())
    });
    let mut e = open(br#"{"session":true,"publish_audit":true}"#, Some(peer)).unwrap();
    *slot.lock().unwrap() = Some(e.share("session").unwrap());
    assert_eq!(
        call(&mut *e, "withdraw", Value::Null)["decision"],
        "terminate"
    );
    assert!(slot.lock().unwrap().is_none());
}

#[test]
fn exported_network_preserves_the_audit_sink_and_rechecks_grants() {
    let (tx, rx) = std::sync::mpsc::channel();
    let sink = Peer::new(move |method, bytes| {
        assert_eq!(method, "admission.audit");
        tx.send(parse::<Value>(bytes)?).unwrap();
        Ok(Vec::new())
    });
    let admission = open(br#"{"publish_audit":true}"#, Some(sink)).unwrap();
    let authority = admission.share("network").unwrap();
    drop(admission);
    let loader = Peer::new(|method, _| {
        assert_eq!(method, "network.grants");
        json(object!({"plugin":"example"}))
    });
    let mut network =
        with_shared(&[authority], || crate::network::open(b"{}", Some(loader))).unwrap();
    let denied = call(
        &mut *network,
        "connect_tcp",
        object!({"address":"127.0.0.1:9","purpose":"Preview"}),
    );
    assert_eq!(denied["status"], "denied");
    let event = rx.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(event["audit_id"], denied["audit_id"]);
    assert_eq!(event["plugin"], "example");
    assert_eq!(event["reason"], denied["reason"]);
}

#[test]
fn preparation_deadline_carries_pending_evidence_into_authorized_refusal() {
    use std::{
        io::{Read, Write},
        net::{Shutdown, TcpStream},
        sync::{
            atomic::{AtomicUsize, Ordering},
            mpsc,
        },
    };
    let (tx, rx) = mpsc::channel();
    let step = AtomicUsize::new(0);
    let buffer = Mutex::new(Vec::new());
    let peer = Peer::new(move |method, data| match method {
        "admission.grants" => {
            json(object!({"bind":"127.0.0.1:0","peers":["127.0.0.1"],"purpose":"preview"}))
        }
        "admission.begin" => Ok(Vec::new()),
        "admission.open" => {
            let mut pending = buffer.lock().unwrap();
            pending.extend_from_slice(data);
            if pending.ends_with(b"\r\n\r\n") {
                Ok(std::mem::take(&mut *pending))
            } else {
                Ok(Vec::new())
            }
        }
        "admission.prepare" => json(match step.fetch_add(1, Ordering::Relaxed) {
            0 => object!({"op":"begin","stage":"encoder"}),
            1 => {
                object!({"op":"assess","request":{"condition":{"reason":"ENCODER_NO_VIABLE_BACKEND"},"evidence":"observation"}})
            }
            2 => {
                assert_eq!(
                    parse::<Value>(data)?["result"]["decision"],
                    "needs_evidence"
                );
                object!({"op":"refuse","reason":"deadline"})
            }
            _ => panic!("unexpected preparation step"),
        }),
        "admission.authorized" => {
            tx.send(parse::<Value>(data)?).unwrap();
            Ok(Vec::new())
        }
        "admission.seal" => Ok(data.to_vec()),
        _ => panic!("unexpected callback"),
    });
    let mut endpoint = open(br#"{"plugin":"fixture","deadline_ms":0}"#, Some(peer)).unwrap();
    let e = &mut *endpoint;
    let bound = call(e, "exchange.listen", Value::Null);
    let mut client = TcpStream::connect(bound["local"].as_str().unwrap()).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    client
        .write_all(b"PLAY * RTSP/1.0\r\nCSeq: 19\r\n\r\n")
        .unwrap();
    client.shutdown(Shutdown::Write).unwrap();
    let refusal = call(e, "exchange.serve", Value::Null);
    assert_eq!(refusal["status"], "denied");
    assert_eq!(refusal["reason"], "STREAM_PREPARATION_DEADLINE_EXCEEDED");
    let action = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(action["audit_id"], refusal["audit_id"]);
    let mut reply = String::new();
    client.read_to_string(&mut reply).unwrap();
    assert!(reply.starts_with("RTSP/1.0 503 Service Unavailable\r\nCSeq: 19\r\n"));
    assert!(reply.contains(&format!("X-Vibeshine-Audit-ID: {}\r\n", action["audit_id"])));
    let journal = call(e, "audit", Value::Null);
    let lookup = |reason: &str| {
        journal
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event["reason"] == reason)
            .unwrap()
    };
    let observation = lookup("ENCODER_NO_VIABLE_BACKEND");
    let deadline = lookup("STREAM_PREPARATION_DEADLINE_EXCEEDED");
    assert_eq!(observation["target"], action["target"]);
    assert_eq!(deadline["target"], action["target"]);
    assert_eq!(
        deadline["evidence"]["deadline"]["audit_id"],
        observation["audit_id"]
    );
    assert_eq!(deadline["error"], "encoder");
    assert_eq!(deadline["decision"], "reject");
}

fn grant<T: Send + Sync + 'static>(source: &dyn Endpoint, name: &str) -> Arc<T> {
    with_shared(&[source.share(name).unwrap()], || shared::<T>().unwrap())
}

#[test]
fn request_and_session_transfer_once_and_keep_original_authority() {
    let mut initial = open(
        br#"{"component":"trusted","plugin":"fixture","deadline_ms":0}"#,
        None,
    )
    .unwrap();
    let request = grant::<RequestGrant>(&*initial, "request");
    let duplicate = grant::<RequestGrant>(&*initial, "request");
    assert!(initial.share("active_session").is_err());
    let parent = initial.share("admission_host").unwrap();
    let mut session = with_shared(&[parent], || {
        assert!(open(br#"{"session":true,"component":"changed"}"#, None).is_err());
        assert!(open(br#"{"session":false}"#, None).is_err());
        open(br#"{"session":true}"#, None).unwrap()
    });
    assert!(session.share("request").is_err());
    let active = grant::<SessionGrant>(&*session, "active_session");
    let unrelated = open(
        br#"{"session":true,"component":"trusted","plugin":"fixture"}"#,
        None,
    )
    .unwrap();
    assert!(!request.matches(&grant::<SessionGrant>(&*unrelated, "active_session")));
    assert!(request.matches(&active));
    assert!(Arc::ptr_eq(&request.audit(), &active.audit()));
    let target_id = call(&mut *initial, "target", Value::Null);
    let target = request.take().unwrap();
    assert_eq!(target.id().serial(), target_id["serial"].as_u64().unwrap());
    assert!(duplicate.take().is_err());
    assert!(
        initial
            .call(
                "assess",
                br#"{"condition":{"reason":"AUTH_INVALID"},"evidence":"observation"}"#
            )
            .is_err()
    );
    call(&mut *initial, "report", object!({"reason":"AUTH_INVALID"}));
    request.can_activate().unwrap();
    let active_target = active.take().unwrap();
    assert!(active.take().is_err());
    let withdrawal = call(&mut *session, "withdraw", Value::Null);
    assert!(active.closed());
    assert_eq!(active.delivery(), Some(false));
    assert_eq!(active.enforcement().unwrap().target(), active_target.id());
    assert_eq!(
        withdrawal["audit_id"],
        call(&mut *session, "settle", Value::Null)["audit_id"]
    );
    assert_eq!(
        call(&mut *initial, "audit", Value::Null)[1]["plugin"],
        "fixture"
    );
    let mut settled = open(br#"{"session":true}"#, None).unwrap();
    let never = grant::<SessionGrant>(&*settled, "active_session");
    call(&mut *settled, "settle", Value::Null);
    assert!(never.take().is_err());
}

#[test]
fn ordinary_deadline_links_only_unresolved_host_assessment_even_after_eviction() {
    for recover in [false, true] {
        let mut endpoint = open(br#"{"deadline_ms":0,"capacity":1}"#, None).unwrap();
        let e = &mut *endpoint;
        let condition = object!({"reason":"ENCODER_NO_VIABLE_BACKEND"});
        let obs = call(
            e,
            "assess",
            object!({"condition":condition,"evidence":"observation"}),
        );
        assert_eq!(obs["decision"], "needs_evidence");
        if recover {
            call(
                e,
                "assess",
                object!({"condition":condition,"evidence":{"fallbacks":{"complete":true,"candidates":[{"name":"alternate","status":"available"}]}}}),
            );
        }
        call(e, "report", object!({"reason":"AUTH_INVALID"}));
        let deadline = object!({"condition":{"reason":"STREAM_PREPARATION_DEADLINE_EXCEEDED"},"evidence":"deadline"});
        let request = grant::<RequestGrant>(e, "request");
        let (_, proof) = request.assessment(&json(&deadline).unwrap()).unwrap();
        let HostEvidence::PreparationDeadline { pending, .. } = proof else {
            panic!()
        };
        assert_eq!(pending.is_none(), recover);
        call(e, "assess", deadline);
        let journal = call(e, "audit", Value::Null);
        let expected = if recover {
            Value::Null
        } else {
            object!({"reason":"ENCODER_NO_VIABLE_BACKEND","audit_id":obs["audit_id"]})
        };
        assert_eq!(journal[0]["evidence"]["deadline"], expected);
        assert!(request.take().is_err());
    }
}

#[test]
fn stage_registration_is_bounded_reused_and_scoped() {
    let a = exchange::register(vec![
        "plugin-specific stage".into(),
        "plugin-specific stage".into(),
    ])
    .unwrap();
    let b = exchange::register(vec!["plugin-specific stage".into()]).unwrap();
    assert_eq!(a.len(), 1);
    assert!(std::ptr::eq(a[0], b[0]));
    assert!(exchange::stage_name(&[], a[0]).is_err());
    assert_eq!(exchange::stage_name(&a, a[0]).unwrap(), a[0]);
    assert!(exchange::register(vec!["host".into(); 257]).is_err());
    assert!(exchange::register(vec!["x".repeat(129)]).is_err());
    assert!(exchange::register(vec!["invalid\nlabel".into()]).is_err());
    assert!(exchange::register((0..256).map(|n| format!("other stage {n}")).collect()).is_err());
}

#[test]
fn only_the_first_unretired_exchange_attempt_can_activate_after_delivery() {
    use std::{
        io::{Read, Write},
        net::{Shutdown, TcpStream},
        sync::atomic::{AtomicUsize, Ordering},
    };
    for retire in [false, true] {
        let holder = Arc::new(Mutex::new(None::<Arc<RequestGrant>>));
        let grant_slot = holder.clone();
        let step = AtomicUsize::new(0);
        let opened = Mutex::new(Vec::new());
        let peer = Peer::new(move |method, data| match method {
            "admission.grants" => {
                json(object!({"bind":"127.0.0.1:0","peers":["127.0.0.1"],"purpose":"preview"}))
            }
            "admission.begin" => Ok(vec![]),
            "admission.open" => {
                let mut bytes = opened.lock().unwrap();
                bytes.extend_from_slice(data);
                if bytes.ends_with(b"\r\n\r\n") {
                    Ok(std::mem::take(&mut *bytes))
                } else {
                    Ok(vec![])
                }
            }
            "admission.prepare" => {
                let request = grant_slot.lock().unwrap().clone().unwrap();
                assert!(request.can_activate().is_err());
                json(match step.fetch_add(1, Ordering::Relaxed) {
                    0 => {
                        assert!(request.take().is_err());
                        object!({"op":"begin","stage":"custom encoder"})
                    }
                    1 => {
                        let mut t = request.take()?;
                        assert!(t.exchange_is_pending());
                        assert!(request.take().is_err());
                        let receipt = t.assess(
                            Origin::component("host"),
                            Condition::new(ReasonCode::EncoderNoViableBackend),
                            HostEvidence::Observation,
                        );
                        assert_eq!(receipt.decision, Decision::NeedsEvidence);
                        if retire {
                            object!({"op":"retire"})
                        } else {
                            object!({"op":"reply"})
                        }
                    }
                    2 => {
                        assert!(request.closed());
                        object!({"op":"begin","stage":"custom encoder"})
                    }
                    3 => {
                        assert!(request.closed());
                        object!({"op":"reply"})
                    }
                    _ => panic!(),
                })
            }
            "admission.seal" => Ok(data.to_vec()),
            _ => panic!("unexpected callback"),
        });

        let mut endpoint = open(
            br#"{"plugin":"fixture","session":true,"stages":["custom encoder"]}"#,
            Some(peer),
        )
        .unwrap();
        let e = &mut *endpoint;
        let request = grant::<RequestGrant>(e, "exchange");
        assert!(request.matches(&grant::<SessionGrant>(e, "active_session")));
        assert!(e.share("exchange").is_err());
        *holder.lock().unwrap() = Some(request.clone());
        let bound = call(e, "exchange.listen", Value::Null);
        let mut client = TcpStream::connect(bound["local"].as_str().unwrap()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        client
            .write_all(b"PLAY * RTSP/1.0\r\nCSeq: 23\r\n\r\n")
            .unwrap();
        client.shutdown(Shutdown::Write).unwrap();
        assert_eq!(call(e, "exchange.serve", Value::Null)["status"], "served");
        holder.lock().unwrap().take();
        let mut reply = String::new();
        client.read_to_string(&mut reply).unwrap();
        assert!(reply.starts_with("RTSP/1.0 200 OK"));
        assert!(request.closed());
        assert_eq!(request.can_activate().is_ok(), !retire);
        assert!(request.take().is_err());
        let journal = call(e, "audit", Value::Null);
        assert!(
            journal
                .as_array()
                .unwrap()
                .iter()
                .any(|ev| ev["reason"] == "ENCODER_NO_VIABLE_BACKEND"
                    && ev["target"]["kind"] == "request")
        );
    }
}
