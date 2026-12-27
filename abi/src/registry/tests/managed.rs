use super::*;
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};

const UNRESOLVED: &[u8] = br#"{"condition":{"reason":"ENCODER_NO_VIABLE_BACKEND"},"evidence":{"fallbacks":{"complete":false,"candidates":[]}}}"#;
const DEADLINE: &[u8] =
    br#"{"condition":{"reason":"STREAM_PREPARATION_DEADLINE_EXCEEDED"},"evidence":"deadline"}"#;

fn provider(owners: &[Shared]) -> Box<dyn Endpoint> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let id = format!("managed{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let config = json(object!({"providers":[id],"admission":"shared"})).unwrap();
    let prefix = format!("registry.{id}.");
    let peer = Peer::new(
        move |method, _| match method.strip_prefix(&prefix).unwrap() {
            "encoder.enumerate" => catalog(),
            "encoder.probe" | "encoder.open" | "encoder.cleanup" => json(EncoderResult::Ok(())),
            "encoder.poll" => media::encode_output(Ok(DrainResult::Pending)),
            _ => Err(Error::unsupported()),
        },
    );
    with_shared(owners, || open(&config, Some(peer))).unwrap()
}

fn session(source: &dyn Endpoint) -> Box<dyn Endpoint> {
    with_shared(&[source.share("admission_host").unwrap()], || {
        crate::admission::open(br#"{"session":true}"#, None)
    })
    .unwrap()
}

#[test]
fn authority_requires_the_right_host_and_phase_without_private_fallback() {
    let source = crate::admission::open(b"{}", None).unwrap();
    let destination = session(&*source);
    let unrelated = crate::admission::open(br#"{"session":true}"#, None).unwrap();
    let req = source.share("request").unwrap();
    let active = destination.share("active_session").unwrap();
    assert!(open(br#"{"admission":"shared"}"#, None).is_err());
    for owners in [
        vec![active.clone()],
        vec![req.clone(), unrelated.share("active_session").unwrap()],
        vec![req.clone(), destination.share("session").unwrap()],
        vec![source.share("admission_host").unwrap()],
    ] {
        assert!(with_shared(&owners, || open(b"{}", None)).is_err());
    }
    for config in [
        br#"{"admission":"private"}"#.as_slice(),
        br#"{"deadline_ms":0}"#,
    ] {
        assert!(with_shared(std::slice::from_ref(&req), || open(config, None)).is_err());
    }
    let mut registry = provider(std::slice::from_ref(&req));
    let mut competitor = provider(&[source.share("request").unwrap(), active]);
    assert!(registry.call("activate", &[]).is_err());
    let mut forged: Value = parse(&request()).unwrap();
    forged["target"] = object!(1);
    assert!(registry.call("start", &json(forged).unwrap()).is_err());
    assert_eq!(
        competitor.call("qualifies_offer", &request()).unwrap(),
        b"true"
    );
    registry.call("start", &request()).unwrap();
    assert!(competitor.call("start", &request()).is_err());
    assert!(registry.call("activate", &[]).is_err());
    assert!(registry.call("assess_target", DEADLINE).is_err());
    drop(registry);
    assert!(competitor.call("start", &request()).is_err());
}

#[test]
fn retries_use_the_original_request_and_terminal_failure_is_delivered_once() {
    for unresolved in [true, false] {
        let observed = Arc::new(Mutex::new(Vec::new()));
        let events = observed.clone();
        let peer = Peer::new(move |method, bytes| {
            events
                .lock()
                .unwrap()
                .push((method.to_owned(), parse::<Value>(bytes)?));
            if method == "admission.enforce" {
                return Err(Error::failed("delivery unavailable"));
            }
            Ok(vec![])
        });
        let mut source = crate::admission::open(br#"{"publish_audit":true}"#, Some(peer)).unwrap();
        let id = get(&mut *source, "target")["serial"].clone();
        let owner = source.share("request").unwrap();
        let cfg = json(object!({"pending_alternative":unresolved})).unwrap();
        let mut registry = with_shared(&[owner], || open(&cfg, None)).unwrap();
        drop(source);
        for _ in 0..2 {
            assert!(registry.call("start", &request()).is_err());
        }
        let audit = get(&mut *registry, "audit");
        let entries = audit.as_array().unwrap();
        assert_eq!(entries.len(), if unresolved { 2 } else { 1 });
        assert!(entries.iter().all(|e| e["target"] == id));
        let receipt = get(&mut *registry, "enforcement");
        let log = observed.lock().unwrap();
        assert_eq!(log[0].0, "admission.audit");
        assert_eq!(log[0].1["target"]["serial"], id);
        if unresolved {
            assert!(receipt.is_null());
            assert!(log.iter().all(|entry| entry.0 == "admission.audit"));
        } else {
            assert_eq!(receipt["audit_id"], entries[0]["audit_id"]);
            assert_eq!(receipt["delivered"], false);
            assert_eq!(log.len(), 2);
            assert_eq!(log[1].0, "admission.enforce");
            assert_eq!(log[1].1["audit_id"], receipt["audit_id"]);
        }
    }
}

#[test]
fn activation_preserves_session_withdrawal_audit_and_enforcement() {
    let peer = Peer::new(|method, _| {
        assert_eq!(method, "admission.enforce");
        Ok(vec![])
    });
    let mut source = crate::admission::open(br#"{"deadline_ms":60000}"#, Some(peer)).unwrap();
    let mut destination = session(&*source);
    let owners = [
        source.share("request").unwrap(),
        destination.share("active_session").unwrap(),
    ];
    let mut registry = provider(&owners);
    let mut observer = with_shared(&[destination.share("session").unwrap()], || {
        crate::admission::open(b"{}", None)
    })
    .unwrap();
    let id: Value = parse(&registry.call("start", &request()).unwrap()).unwrap();
    assert_eq!(id, get(&mut *source, "target")["serial"]);
    let pending: Value = parse(&registry.call("assess_target", UNRESOLVED).unwrap()).unwrap();
    let due: Value = parse(&registry.call("assess_target", DEADLINE).unwrap()).unwrap();
    assert_eq!(due["decision"], "NeedsEvidence");
    assert_eq!(
        get(&mut *source, "audit")[1]["evidence"]["deadline"]["audit_id"],
        pending["audit_id"]
    );
    let target = get(&mut *destination, "target");
    assert!(
        registry
            .call("activate", &json(&target["serial"]).unwrap())
            .is_err()
    );
    assert_eq!(get(&mut *registry, "activate"), target["serial"]);
    assert!(registry.call("activate", &[]).is_err());
    let receipt: Value = parse(&registry.call("assess_target", UNRESOLVED).unwrap()).unwrap();
    let journal = get(&mut *destination, "audit");
    assert_eq!(journal[2]["target"], target);
    assert_eq!(journal[2]["audit_id"], receipt["audit_id"]);
    let withdrawn = get(&mut *observer, "withdraw");
    assert_eq!(withdrawn["decision"], "terminate");
    let action = get(&mut *registry, "enforcement");
    assert_eq!(action["target"], target["serial"]);
    assert_eq!(action["audit_id"], withdrawn["audit_id"]);
    assert_eq!(action["delivered"], true);
    assert_eq!(
        get(&mut *observer, "settle")["audit_id"],
        action["audit_id"]
    );
    assert!(registry.call("poll", &[]).is_err());
    assert!(registry.call("assess_target", UNRESOLVED).is_err());
    assert_eq!(get(&mut *registry, "audit").as_array().unwrap().len(), 4);
}

#[test]
fn session_failure_reaches_the_same_gate_and_recorder_cannot_reenter() {
    use std::cell::RefCell;
    thread_local! {
        static OBSERVER: RefCell<Option<Box<dyn Endpoint>>> = const { RefCell::new(None) };
    }
    let attempts = Arc::new(AtomicUsize::new(0));
    let counter = attempts.clone();
    let peer = Peer::new(move |method, _| {
        if method == "admission.audit" {
            OBSERVER.with_borrow_mut(|slot| {
                if let Some(owner) = slot {
                    assert_eq!(owner.call("assess_target", UNRESOLVED).unwrap_err().code, 4);
                    counter.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
        Ok(vec![])
    });
    let source = crate::admission::open(br#"{"publish_audit":true}"#, Some(peer)).unwrap();
    let mut destination = session(&*source);
    let mut registry = provider(&[
        source.share("request").unwrap(),
        destination.share("active_session").unwrap(),
    ]);
    registry.call("start", &request()).unwrap();
    let active = get(&mut *registry, "activate");
    assert!(OBSERVER.replace(Some(registry)).is_none());
    destination
        .call("report", br#"{"reason":"ENCODER_NO_VIABLE_BACKEND"}"#)
        .unwrap();
    let mut registry = OBSERVER.take().unwrap();
    assert_eq!(attempts.load(Ordering::Relaxed), 1);
    let terminal = br#"{"condition":{"reason":"ENCODER_NO_VIABLE_BACKEND"},"evidence":{"fallbacks":{"complete":true,"candidates":[]}}}"#;
    let verdict: Value = parse(&registry.call("assess_target", terminal).unwrap()).unwrap();
    assert_eq!(verdict["decision"], "Terminate");
    let enforcement = get(&mut *destination, "enforcement");
    assert_eq!(enforcement["action"]["target"]["serial"], active);
    assert_eq!(enforcement["action"]["audit_id"], verdict["audit_id"]);
    assert_eq!(
        get(&mut *destination, "withdraw")["decision"],
        "already_enforced"
    );
    assert_eq!(get(&mut *destination, "settle"), enforcement["action"]);
    assert_eq!(
        get(&mut *registry, "enforcement")["audit_id"],
        verdict["audit_id"]
    );
}

#[test]
fn settled_session_refuses_activation_and_suppresses_pending_output() {
    for early in [false, true] {
        let source = crate::admission::open(b"{}", None).unwrap();
        let mut destination = session(&*source);
        let mut registry = provider(&[
            source.share("request").unwrap(),
            destination.share("active_session").unwrap(),
        ]);
        registry.call("start", &request()).unwrap();
        if !early {
            registry.call("activate", &[]).unwrap();
            registry.call("request_output", &[]).unwrap();
        }
        assert!(get(&mut *destination, "settle").is_null());
        if early {
            assert!(registry.call("activate", &[]).is_err());
        } else {
            let started = std::time::Instant::now();
            loop {
                let error = registry.call("finish", &[]).unwrap_err();
                if error.code != 4 {
                    assert_eq!(error.code, 2);
                    break;
                }
                assert!(started.elapsed().as_secs() < 5);
                std::thread::yield_now();
            }
            assert!(registry.call("assess_target", UNRESOLVED).is_err());
        }
        assert!(get(&mut *registry, "enforcement").is_null());
    }
}

#[test]
fn governed_writer_owns_refusal_and_only_the_written_attempt_can_activate() {
    use std::{
        cell::RefCell,
        io::{Read, Write},
        net::{Shutdown, TcpStream},
        time::Duration,
    };
    // The registry, like a C endpoint, must stay on the opening thread.
    thread_local! {
        static OWNER: RefCell<Option<Box<dyn Endpoint>>> = const { RefCell::new(None) };
    }
    fn registry<T>(f: impl FnOnce(&mut dyn Endpoint) -> T) -> T {
        OWNER.with_borrow_mut(|owner| f(owner.as_deref_mut().unwrap()))
    }
    #[derive(Clone, Copy, PartialEq)]
    enum Outcome {
        Written,
        Retired,
        Rejected,
    }
    for outcome in [Outcome::Written, Outcome::Retired, Outcome::Rejected] {
        let step = AtomicUsize::new(0);
        let request_id = Mutex::new(Value::Null);
        let buffer = Mutex::new(Vec::new());
        let peer = Peer::new(move |method, bytes| match method {
            "admission.grants" => {
                json(object!({"bind":"127.0.0.1:0","peers":["127.0.0.1"],"purpose":"preview"}))
            }
            "admission.begin" => Ok(vec![]),
            "admission.open" => {
                let mut data = buffer.lock().unwrap();
                data.extend_from_slice(bytes);
                if data.ends_with(b"\r\n\r\n") {
                    Ok(std::mem::take(&mut *data))
                } else {
                    Ok(vec![])
                }
            }
            "admission.prepare" => registry(|e| {
                let msg: Value = parse(bytes)?;
                json(match step.fetch_add(1, Ordering::Relaxed) {
                    0 => {
                        assert!(e.call("start", &request()).is_err());
                        *request_id.lock().unwrap() = msg["admission"]["serial"].clone();
                        object!({"op":"begin","stage":"encoder"})
                    }
                    1 => {
                        assert_eq!(msg["result"], true);
                        let id: Value = parse(&e.call("start", &request())?)?;
                        assert_eq!(id, *request_id.lock().unwrap());
                        assert!(e.call("activate", &[]).is_err());
                        assert!(e.call("assess_target", DEADLINE).is_err());
                        let complete = outcome == Outcome::Rejected;
                        let proof =
                            json(object!({"condition":{"reason":"ENCODER_NO_VIABLE_BACKEND"},
                            "evidence":{"fallbacks":{"complete":complete,"candidates":[]}}}))?;
                        let reply: Value = parse(&e.call("assess_target", &proof)?)?;
                        assert_eq!(
                            reply["decision"],
                            if complete { "Reject" } else { "NeedsEvidence" }
                        );
                        let events = get(e, "audit");
                        let event = events.as_array().unwrap().last().unwrap();
                        assert_eq!(event["target"], id);
                        assert_eq!(event["audit_id"], reply["audit_id"]);
                        assert!(get(e, "enforcement").is_null());
                        if complete {
                            assert!(e.call("assess_target", UNRESOLVED).is_err());
                            assert!(e.call("poll", &[]).is_err());
                        }
                        if outcome == Outcome::Retired {
                            object!({"op":"retire"})
                        } else {
                            object!({"op":"reply"})
                        }
                    }
                    2 => {
                        assert!(e.call("assess_target", UNRESOLVED).is_err());
                        assert!(e.call("activate", &[]).is_err());
                        object!({"op":"begin","stage":"encoder"})
                    }
                    3 => {
                        assert_eq!(msg["result"], true);
                        assert!(e.call("assess_target", UNRESOLVED).is_err());
                        object!({"op":"reply"})
                    }
                    _ => panic!("unexpected stage"),
                })
            }),
            "admission.seal" => Ok(bytes.to_vec()),
            _ => panic!("unexpected callback {method}"),
        });
        let mut source = crate::admission::open(
            br#"{"plugin":"managed-stream","session":true,"deadline_ms":0}"#,
            Some(peer),
        )
        .unwrap();
        let session_id = get(&mut *source, "target")["serial"].clone();
        let encoder = provider(&[
            source.share("exchange").unwrap(),
            source.share("active_session").unwrap(),
        ]);
        assert!(OWNER.replace(Some(encoder)).is_none());
        let bound = get(&mut *source, "exchange.listen");
        assert_eq!(bound["status"], "listening", "{bound}");
        let mut client = TcpStream::connect(bound["local"].as_str().unwrap()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        client
            .write_all(b"PLAY * RTSP/1.0\r\nCSeq: 19\r\n\r\n")
            .unwrap();
        client.shutdown(Shutdown::Write).unwrap();
        let result = get(&mut *source, "exchange.serve");
        let mut reply = String::new();
        client.read_to_string(&mut reply).unwrap();
        if outcome == Outcome::Rejected {
            assert_eq!(result["status"], "denied");
            assert_eq!(result["reason"], "ENCODER_NO_VIABLE_BACKEND");
            assert!(reply.contains(&format!("X-Vibeshine-Audit-ID: {}\r\n", result["audit_id"])));
        } else {
            assert_eq!(result["status"], "served");
            assert!(reply.starts_with("RTSP/1.0 200 OK\r\n"));
        }
        let mut encoder = OWNER.take().unwrap();
        assert!(encoder.call("assess_target", UNRESOLVED).is_err());
        if outcome == Outcome::Written {
            assert_eq!(get(&mut *encoder, "activate"), session_id);
            encoder.call("assess_target", UNRESOLVED).unwrap();
            let log = get(&mut *source, "audit");
            assert_eq!(
                log.as_array().unwrap().last().unwrap()["target"]["serial"],
                session_id
            );
        } else {
            assert!(encoder.call("activate", &[]).is_err());
        }
    }
}
