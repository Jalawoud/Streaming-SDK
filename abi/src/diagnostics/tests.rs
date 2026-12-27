use super::*;
use host::outcome::contract::{self, Effect, Scenario};
use serde_json::Value;
use std::sync::{Arc, Mutex, mpsc};

mod activities;
static TRACE_READER: Mutex<()> = Mutex::new(());

fn call(e: &mut dyn Endpoint, m: &str, v: Value) -> Result<Value> {
    parse(&e.call(m, &json(v)?)?)
}

// The process recorder persists between readers. Drain up to its 1,024
// events, one 256-event page at a time, even when other tests emit traces.
fn read_trace(reader: &mut dyn Endpoint) -> Vec<Value> {
    let mut records = Vec::new();
    for _ in 0..4 {
        let batch = call(reader, "trace.read", Value::Null).unwrap();
        let events = batch["events"].as_array().unwrap();
        records.extend_from_slice(events);
        if events.len() < 256 {
            break;
        }
    }
    records
}

#[test]
fn outcomes_retain_explanations_and_validate_observed_effects() {
    let events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = events.clone();
    let mut endpoint = open(
        b"{}",
        Some(Peer::new(move |method, record| {
            assert_eq!(method, "diagnostics.record");
            sink.lock().unwrap().push(parse(record)?);
            Err(Error::failed("dropped"))
        })),
    )
    .unwrap();
    let e = &mut *endpoint;
    assert_eq!(
        call(e, "log", json!({"level":"Info","message":"a\nb"}))
            .unwrap_err()
            .code,
        1
    );
    assert!(events.lock().unwrap().is_empty());
    assert_eq!(
        call(e, "log", json!({"level":"Info","message":"good"}))
            .unwrap_err()
            .code,
        2
    );
    let warning = json!({"operation":"camera","action":"UseFallback","warning":"Camera unavailable","reason":"Busy","outcome":"Using the alternate input","audit_id":92});
    let fallback = call(e, "outcome.explain", warning.clone()).unwrap();
    assert_eq!(fallback["explanation"], warning);
    assert_eq!(events.lock().unwrap().last(), Some(&warning));
    let forwarded = call(
        e,
        "outcome.forward",
        json!({"wrapper":{},"downstream":fallback,"same_result":true}),
    )
    .unwrap();
    assert_eq!(forwarded["inherited"], true);
    assert_eq!(forwarded["decision"], fallback);
    let mut fail = warning;
    fail["action"] = json!("FailOperation");
    fail["outcome"] = json!("No input returned");
    let failure = call(e, "outcome.carry", fail).unwrap();
    let success = call(e, "outcome.fulfilled", Value::Null).unwrap();
    contract::verify(|scenario| {
        use Scenario::*;
        events.lock().unwrap().clear();
        let (observed, decision) = match scenario {
            Fulfilled | Recovery => (Effect::Delivered, success.clone()),
            Idle => (Effect::Idle, success.clone()),
            ExplainedFallback => (Effect::Fallback, fallback.clone()),
            Failed => (Effect::Failed, failure.clone()),
            Unanswered => (Effect::Delivered, json!({})),
            UnexplainedFallback => (
                Effect::Fallback,
                json!({"disposition":{"Changed":"UseFallback"}}),
            ),
            ContradictoryDisposition => (Effect::Failed, success.clone()),
        };
        let expected = match observed {
            Effect::Delivered | Effect::Idle => json!("Fulfilled"),
            Effect::Fallback => json!({"Changed":"UseFallback"}),
            Effect::Failed => json!({"Changed":"FailOperation"}),
        };
        let result = call(
            e,
            "outcome.check",
            json!({"decision":decision,"success":observed!=Effect::Failed,"expected":expected}),
        );
        let violation = events
            .lock()
            .unwrap()
            .iter()
            .any(|w| w["operation"] == "outcome.check");
        (
            if result.is_ok() {
                observed
            } else {
                Effect::Failed
            },
            violation,
        )
    });
}

#[test]
fn scope_joins_helper_and_releases_resources_in_reverse_order() {
    let (sender, receiver) = mpsc::channel();
    let mut endpoint = open(
        b"{}",
        Some(Peer::new(move |m, b| {
            sender.send((m.to_owned(), b.to_vec())).unwrap();
            Ok(b"null".to_vec())
        })),
    )
    .unwrap();
    let mut other = open(b"{}", None).unwrap();
    let e = &mut *endpoint;
    let key = json!({"after_release":"diagnostics.test.owner"});
    call(e, "lifecycle.reserve", key.clone()).unwrap();
    assert!(call(&mut *other, "lifecycle.reserve", key.clone()).is_err());
    for name in ["one", "two"] {
        call(e, "lifecycle.defer", json!(name)).unwrap();
    }
    assert_eq!(
        call(e, "lifecycle.started", Value::Null).unwrap(),
        "running"
    );
    call(e, "lifecycle.helper", json!({"name":"foo","capacity":1})).unwrap();
    e.call("lifecycle.send.foo", &[0, 255, 0]).unwrap();
    let next = || receiver.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(next(), ("diagnostics.work.foo".into(), vec![0, 255, 0]));
    assert_eq!(
        call(e, "lifecycle.cancel", Value::Null).unwrap(),
        "retiring"
    );
    assert_eq!(
        call(e, "lifecycle.started", Value::Null).unwrap(),
        "retiring"
    );
    assert!(e.call("lifecycle.send.foo", b"").is_err());
    assert_eq!(
        call(e, "lifecycle.finish", Value::Null).unwrap(),
        "finished"
    );
    for name in ["two", "one"] {
        assert_eq!(next(), ("diagnostics.cleanup".into(), json(name).unwrap()));
    }
    call(&mut *other, "lifecycle.reserve", key).unwrap();
}

#[test]
fn declaration_and_snapshot_use_host_validation() {
    let mut endpoint = open(b"{}", None).unwrap();
    let e = &mut *endpoint;
    let op = call(e, "privileges.network", json!(["tcp", "camera"])).unwrap();
    let request = call(
        e,
        "privileges.with_private_storage",
        json!({"optional":[op]}),
    )
    .unwrap();
    assert_eq!(request["required"].as_array().unwrap().len(), 2);
    assert!(
        call(
            e,
            "privileges.validate",
            json!({"required":[op],"optional":[op]})
        )
        .is_err()
    );
    let snapshot = json!({"level":"user","revision":1,"operations":[op]});
    assert_eq!(
        call(e, "privileges.allows", json!([snapshot, op])).unwrap(),
        true
    );
    let other = call(e, "privileges.file", json!(["read", "camera"])).unwrap();
    assert_eq!(
        call(e, "privileges.allows", json!([snapshot, other])).unwrap(),
        false
    );
    assert!(call(e, "privileges.file", json!(["read", "../secret"])).is_err());
}

#[test]
fn trace_action_preserves_binary_result_and_records_timing() {
    let _guard = TRACE_READER.lock().unwrap();
    let config = br#"{"owner":"test-trace","recorder_capacity":1024}"#;
    let mut endpoint = open(
        config,
        Some(Peer::new(|m, _| {
            assert_eq!(m, "diagnostics.action");
            assert_eq!(service("trace.outcome", b"")?, br#""completed""#);
            assert!(service("trace.mark", br#""invalid label""#).is_err());
            service("trace.mark", br#""frame.ready""#)?;
            Ok(vec![1, 255, 0])
        })),
    )
    .unwrap();
    assert!(open(config, None).is_err());
    let e = &mut *endpoint;
    read_trace(e);
    // Exercise a nonempty feed deterministically. The probe must be found
    // even when its entire first page contains unrelated worker stages.
    for _ in 0..256 {
        e.call("trace.stage", br#""background""#).unwrap();
    }
    assert_eq!(
        e.call(
            "trace.action",
            br#"{"operation":"abi.trace.probe","budget_ns":9000}"#
        )
        .unwrap(),
        [1, 255, 0]
    );
    let events = read_trace(e);
    assert!(events.len() > 256);
    let queue = events
        .iter()
        .find(|v| v["operation"] == "abi.trace.probe")
        .unwrap();
    assert_eq!(queue["budget_ns"], 9000);
    assert!(
        events
            .iter()
            .any(|v| v["kind"] == "stage" && v["name"] == "frame.ready" && v["id"] == queue["id"])
    );
    let terminal = events
        .iter()
        .find(|v| v["id"] == queue["id"] && v["kind"] == "finished")
        .unwrap();
    assert_eq!(terminal["outcome"], "completed");
    drop(endpoint);
    open(config, None).unwrap();
}

#[test]
fn declarations_match_typed_operation_builders() {
    use host::interfaces::{
        Method,
        extensions::{Hook, Topic},
    };
    let mut endpoint = open(b"{}", None).unwrap();
    let e = &mut *endpoint;
    let method = Method::<(), ()>::new("test.service", 2, 1, "start");
    let op = Operation::method(method);
    assert_eq!(
        call(e, "privileges.method", json!(["user", op])).unwrap(),
        json!(op)
    );
    let topic = Topic::<()>::new("sample");
    for (name, want) in [
        ("hook", Operation::hook(&Hook::<(), ()>::new("sample"))),
        ("publish", Operation::publish(&topic)),
        ("read", Operation::read(&topic)),
    ] {
        let method = format!("privileges.{name}");
        assert_eq!(call(e, &method, json!("sample")).unwrap(), json!(want));
        assert!(call(e, &method, json!("../invalid")).is_err());
    }
    assert_eq!(
        call(e, "privileges.parse_network", json!("network.udp.stream")).unwrap(),
        json!(["udp", "stream"])
    );
    assert_eq!(
        call(e, "privileges.parse_file", json!("file.write.clip")).unwrap(),
        json!(["write", "clip"])
    );
    assert_eq!(
        call(e, "privileges.parse_file", json!("file.read../x")).unwrap(),
        Value::Null
    );
    assert_eq!(
        call(
            e,
            "privileges.is_private_storage",
            json!(Operation::private_storage()[0])
        )
        .unwrap(),
        true
    );
    let grants = EffectiveGrants::new(host::privileges::Level::User, 9, vec![op.clone()]).unwrap();
    let snapshot = call(e, "privileges.snapshot", json!(grants)).unwrap();
    assert_eq!(
        snapshot,
        json!({"level":grants.level(),"operations":grants.operations(),"revision":grants.revision()})
    );
    let native = NativeApproval::new(
        format!("publisher:{}:camera", "e".repeat(64)),
        "a".repeat(64),
        11,
        vec![op.clone()],
    )
    .unwrap();
    let snapshot = call(e, "privileges.native", json!(native)).unwrap();
    assert_eq!(
        snapshot,
        json!({"owner":native.owner(),"artifact":native.artifact(),"level":"root","revision":native.revision(),"operations":native.operations()})
    );
    assert_eq!(
        call(e, "privileges.native_allows", json!([snapshot, op])).unwrap(),
        true
    );
}

#[test]
fn scoped_resources_and_shutdown_order() {
    let order = Arc::new(Mutex::new(Vec::new()));
    let capture = order.clone();
    let mut endpoint = open(
        b"{}",
        Some(Peer::new(move |m, data| {
            if m == "diagnostics.cleanup" {
                capture.lock().unwrap().push(parse::<String>(data)?);
            }
            json(())
        })),
    )
    .unwrap();
    let mut other = open(b"{}", None).unwrap();
    let e = &mut *endpoint;
    let reuse = json!({"after_release":"test.diagnostics.fence"});
    call(e, "lifecycle.claim", json!(["first", reuse])).unwrap();
    assert!(call(&mut *other, "lifecycle.reserve", reuse.clone()).is_err());
    call(e, "lifecycle.confirm_release", json!("first")).unwrap();
    assert!(call(e, "lifecycle.confirm_release", json!("first")).is_err());
    call(&mut *other, "lifecycle.reserve", reuse).unwrap();
    let owner = Arc::new(());
    assert!(call(e, "lifecycle.pin_owner", json!("backend")).is_err());
    with_test_resource(
        "backend",
        "provider.owner",
        NonZeroUsize::MIN,
        0,
        owner.clone(),
        || {
            call(e, "lifecycle.pin_owner", json!("backend")).unwrap();
        },
    );
    assert_eq!(Arc::strong_count(&owner), 2);
    call(e, "lifecycle.drop_owner", json!("backend")).unwrap();
    assert_eq!(Arc::strong_count(&owner), 1);
    call(e, "lifecycle.defer", json!("last")).unwrap();
    call(e, "lifecycle.finish_with", json!("first")).unwrap();
    assert_eq!(*order.lock().unwrap(), ["first", "last"]);
    assert!(call(e, "lifecycle.finish_with", json!("again")).is_err());
}

#[test]
fn worker_forwarding_cleanup_and_legacy_diagnostics() {
    let (tx, rx) = mpsc::channel();
    let peer = Peer::new(move |method, data| {
        assert_eq!(method, "diagnostics.record");
        tx.send(parse::<Value>(data)?).unwrap();
        json(())
    });
    let mut endpoint = open(b"{}", Some(peer.clone())).unwrap();
    let e = &mut *endpoint;
    let read = || rx.recv_timeout(Duration::from_secs(2)).unwrap();
    e.call(
        "log.forward",
        b"junk\n{\"level\":\"Debug\",\"message\":\"worker started\"}\n",
    )
    .unwrap();
    assert_eq!(read()["message"], "worker started");
    for level in ["Trace", "Debug", "Info", "Warn", "Error", "Fatal"] {
        call(e, "log.message", json!([level, "hello"])).unwrap();
        assert_eq!(read()["level"], level);
    }
    let warning = json!(["Not available", "Busy", "Skipped"]);
    call(e, "log.warning", warning.clone()).unwrap();
    assert_eq!(read()["outcome"], "Skipped");
    call(
        e,
        "lifecycle.warn",
        json!({"reason":"cleanup timed out","audit_id":92}),
    )
    .unwrap();
    assert_eq!(read()["audit_id"], 92);
    call(e, "lifecycle.warn_within", json!(["busy", 1_000_000])).unwrap();
    assert_eq!(read()["reason"], "busy");
    let mut legacy = open(br#"{"sink":"failures"}"#, Some(peer)).unwrap();
    call(&mut *legacy, "log.warning", warning).unwrap();
    let event = read();
    assert!(event["reason"].as_str().unwrap().contains("Busy"));
    assert!(event.get("warning").is_none());
    assert_eq!(
        call(e, "outcome.fulfill", json!({"frames":42})).unwrap(),
        json!({"result":{"frames":42},"decision":{"disposition":"Fulfilled"}})
    );
}

#[test]
fn running_helper_observes_cooperative_stop_without_reentering_owner() {
    let (tx, rx) = mpsc::channel();
    let mut endpoint = open(
        b"{}",
        Some(Peer::new(move |method, _| {
            if method == "diagnostics.work.poll" {
                tx.send(service("lifecycle.cancelled", b"")?).unwrap();
                let deadline = std::time::Instant::now() + Duration::from_secs(3);
                while std::time::Instant::now() < deadline {
                    if service("lifecycle.cancelled", b"")? == b"true" {
                        tx.send(b"true".to_vec()).unwrap();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            json(())
        })),
    )
    .unwrap();
    call(
        &mut *endpoint,
        "lifecycle.helper",
        json!({"name":"poll","capacity":1}),
    )
    .unwrap();
    endpoint.call("lifecycle.send.poll", b"").unwrap();
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), b"false");
    endpoint.call("lifecycle.cancel", b"").unwrap();
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), b"true");
    endpoint.call("lifecycle.finish", b"").unwrap();
    assert!(service("lifecycle.cancelled", b"").is_err());
}
