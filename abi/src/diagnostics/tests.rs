use super::*;
use host::outcome::contract::{self, Effect, Scenario};
use serde_json::Value;
use std::sync::{Arc, Mutex, mpsc};

fn call(e: &mut dyn Endpoint, m: &str, v: Value) -> Result<Value> {
    parse(&e.call(m, &json(v)?)?)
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
    let config = br#"{"owner":"test-trace","recorder_capacity":1024}"#;
    let mut endpoint = open(
        config,
        Some(Peer::new(|m, _| {
            assert_eq!(m, "diagnostics.action");
            Ok(vec![1, 255, 0])
        })),
    )
    .unwrap();
    assert!(open(config, None).is_err());
    let e = &mut *endpoint;
    assert_eq!(
        e.call(
            "trace.action",
            br#"{"operation":"abi.trace.probe","budget_ns":9000}"#
        )
        .unwrap(),
        [1, 255, 0]
    );
    let batch = call(e, "trace.read", Value::Null).unwrap();
    let events = batch["events"].as_array().unwrap();
    let queue = events
        .iter()
        .find(|v| v["operation"] == "abi.trace.probe")
        .unwrap();
    assert_eq!(queue["budget_ns"], 9000);
    let terminal = events
        .iter()
        .find(|v| v["id"] == queue["id"] && v["kind"] == "finished")
        .unwrap();
    assert_eq!(terminal["outcome"], "completed");
    drop(endpoint);
    open(config, None).unwrap();
}
