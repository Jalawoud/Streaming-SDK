use super::*;
use std::{process::Command, sync::Mutex};

fn call(e: &mut dyn Endpoint, m: &str, input: Value) -> Result<Value> {
    parse(&e.call(m, &json(input)?)?)
}

#[test]
fn log_policy_filters_ordinary_messages_and_preserves_audit() {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("host.db");
    let config = json(json!({"database":database,"owner":"camera"})).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let events = seen.clone();
    let mut endpoint = open(
        &config,
        Some(Peer::new(move |method, input| {
            assert_eq!(method, "logs.visit");
            events
                .lock()
                .unwrap()
                .push(parse::<StoredLog>(input)?.message);
            json(false)
        })),
    )
    .unwrap();
    let e = &mut *endpoint;
    assert_eq!(call(e, "parse_log_level", json!("warning")).unwrap(), 3);
    assert!(call(e, "parse_log_level", json!(8)).is_err());
    assert_eq!(
        call(e, "directory", Value::Null).unwrap(),
        json!(log_directory(&database))
    );
    assert_eq!(call(e, "status", Value::Null).unwrap()["is_writer"], true);
    call(e, "set_minimum_level", json!([2, "warn"])).unwrap();
    call(e, "set_minimum_level", json!([1, "trace"])).unwrap();
    call(e, "record", json!({"level":"Info","message":"filtered"})).unwrap();
    call(e, "record", json!({"level":"Warn","message":"visible"})).unwrap();
    let mut raw = json!({"timestamp_ms":1,"plugin":"other","level":"error","message":"imported"});
    assert!(call(e, "submit", raw.clone()).is_err());
    raw["plugin"] = json!("camera");
    call(e, "submit", raw).unwrap();
    // The writer also checks the live policy. Wait for this batch before muting.
    e.call("flush", b"").unwrap();
    call(e, "set_minimum_level", json!([3, "off"])).unwrap();
    let warning = json!({"warning":"Camera unavailable","operation":"capture","action":"UseFallback","reason":"Device busy","outcome":"Using alternate camera","audit_id":7});
    call(e, "record", warning).unwrap();
    e.call("flush", b"").unwrap();
    let records = call(e, "snapshot", Value::Null).unwrap();
    assert_eq!(records.as_array().unwrap().len(), 3);
    assert_eq!(records[2]["audit_id"], 7);
    assert_eq!(records[2]["plugin"], "camera");
    assert_eq!(records[2]["reason"], "Device busy");
    assert_eq!(call(e, "visit", Value::Null).unwrap(), 3);
    assert_eq!(call(e, "visit_reverse", Value::Null).unwrap(), 1);
    assert_eq!(
        *seen.lock().unwrap(),
        [
            "visible",
            "imported",
            "Camera unavailable",
            "Camera unavailable"
        ]
    );
}

#[test]
fn global_sinks_and_collector_are_exercised_in_isolated_processes() {
    const MODE: &str = "STREAMING_ABI_LOG_SINK_TEST";
    let Ok(mode) = std::env::var(MODE) else {
        for kind in ["store", "peer", "collector"] {
            let dir = tempfile::tempdir().unwrap();
            let exe = std::env::current_exe().unwrap();
            let mut cmd = if let Some(runner) = std::env::var_os("STREAMING_SDK_TEST_RUNNER") {
                let mut command = Command::new(runner);
                command.arg(exe);
                command
            } else {
                Command::new(exe)
            };
            let status = cmd
                .arg("--exact")
                .arg("logs::tests::global_sinks_and_collector_are_exercised_in_isolated_processes")
                .env(MODE, kind)
                .env("STREAMING_ABI_LOG_TEST_PATH", dir.path())
                .status()
                .unwrap();
            assert!(status.success());
        }
        return;
    };
    let path = std::env::var_os("STREAMING_ABI_LOG_TEST_PATH").unwrap();
    if mode == "collector" {
        let mut endpoint = open(b"{}", None).unwrap();
        let e = &mut *endpoint;
        assert_eq!(e.call("diagnostics.start", b"").unwrap_err().code, 1);
        assert_eq!(
            call(e, "diagnostics.start", json!("relative"))
                .unwrap_err()
                .code,
            1
        );
        let first = call(e, "diagnostics.start", json!(PathBuf::from(path))).unwrap();
        assert!(first["run"].is_string());
        assert_eq!(
            call(e, "diagnostics.current", Value::Null).unwrap()["run"],
            first["run"]
        );
        assert_eq!(e.call("status", b"").unwrap_err().code, 1);
        return;
    }
    let config = json(json!({"directory":PathBuf::from(path),"owner":"renderer"})).unwrap();
    let observed = Arc::new(Mutex::new(Vec::new()));
    let capture = observed.clone();
    let mut endpoint = open(
        &config,
        Some(Peer::new(move |name, input| {
            assert_eq!(name, "logs.record");
            capture.lock().unwrap().push(parse::<Value>(input)?);
            json(())
        })),
    )
    .unwrap();
    let e = &mut *endpoint;
    assert_eq!(
        call(e, "diagnostics.current", Value::Null).unwrap(),
        Value::Null
    );
    let first = call(e, "diagnostics.start", Value::Null).unwrap();
    assert!(first["run"].is_string());
    assert_eq!(
        call(e, "diagnostics.current", Value::Null).unwrap()["run"],
        first["run"]
    );
    assert!(e.call("diagnostics.start", b"").is_err());
    e.call(&format!("factory.{mode}"), b"").unwrap();
    assert!(e.call("factory.store", b"").is_err());
    let record = json!({"level":"Info","message":"rendered"});
    call(e, "factory.record", record.clone()).unwrap();
    if mode == "store" {
        e.call("flush", b"").unwrap();
        assert_eq!(
            call(e, "snapshot", Value::Null).unwrap()[0]["message"],
            "rendered"
        );
    } else {
        assert_eq!(
            observed.lock().unwrap()[0],
            json!({"diagnostic":record,"owner":"renderer"})
        );
        let cached = diagnostic_logger("renderer");
        drop(endpoint);
        assert_eq!(Arc::strong_count(&observed), 1);
        assert!(cached.info("after close").is_err());
    }
}

#[test]
fn saved_threshold_from_builtin_state_applies_to_the_same_log_database() {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("service.db");
    let config = json(json!({"channel":"builtin","id":"core","database":database})).unwrap();
    let mut state = crate::state::open(&config, None).unwrap();
    let key = json!({"key":"config/v1"});
    assert_eq!(
        call(&mut *state, "json.get", key.clone()).unwrap()["present"],
        false
    );
    call(
        &mut *state,
        "json.put",
        json!({"key":"config/v1","value":[14,{"min_log_level":"warning"}]}),
    )
    .unwrap();
    drop(state);

    let mut logs = open(
        &json(json!({"database":database,"owner":"core"})).unwrap(),
        None,
    )
    .unwrap();
    let mut state = crate::state::open(&config, None).unwrap();
    let readback = call(&mut *state, "json.get", key).unwrap();
    assert_eq!(readback["present"], true);
    let saved = &readback["value"];
    call(
        &mut *logs,
        "set_minimum_level",
        json!([saved[0], saved[1]["min_log_level"]]),
    )
    .unwrap();
    call(
        &mut *logs,
        "record",
        json!({"level":"Info","message":"hidden"}),
    )
    .unwrap();
    call(
        &mut *logs,
        "record",
        json!({"level":"Warn","message":"visible"}),
    )
    .unwrap();
    logs.call("flush", b"").unwrap();
    let stored = call(&mut *logs, "snapshot", Value::Null).unwrap();
    assert_eq!(stored.as_array().unwrap().len(), 1);
    assert_eq!(stored[0]["message"], "visible");
}

#[test]
fn invalid_diagnostic_and_dropped_record_do_not_hide_later_delivery() {
    let dir = tempfile::tempdir().unwrap();
    let config = json(json!({"directory":dir.path(),"owner":"encoder"})).unwrap();
    let mut endpoint = open(&config, None).unwrap();
    let e = &mut *endpoint;
    let mut warning = json!({"warning":"Encoder unavailable","operation":"encode","action":"UseFallback","outcome":"Using software","audit_id":91});
    assert_eq!(call(e, "record", warning.clone()).unwrap_err().code, 1);
    let oversized =
        json!({"timestamp_ms":42,"plugin":"encoder","level":"info","message":"x".repeat(4096)});
    assert_eq!(call(e, "submit", oversized).unwrap_err().code, 1);
    assert_eq!(call(e, "status", Value::Null).unwrap()["dropped"], 1);
    warning["reason"] = json!("Hardware busy");
    call(e, "record", warning).unwrap();
    e.call("flush", b"").unwrap();
    let stored = call(e, "snapshot", Value::Null).unwrap();
    assert_eq!(stored.as_array().unwrap().len(), 1);
    assert_eq!(stored[0]["reason"], "Hardware busy");
    assert_eq!(stored[0]["audit_id"], 91);
    assert_eq!(stored[0]["action"], "UseFallback");
    assert_eq!(stored[0]["outcome"], "Using software");
    let mut feature =
        json!({"warning":"No hardware","reason":"Unavailable","outcome":"Using software"});
    call(e, "record", feature.clone()).unwrap();
    feature["audit_id"] = json!(42);
    // A partial structured warning must not silently lose its audit ID.
    assert_eq!(call(e, "record", feature).unwrap_err().code, 1);
    e.call("flush", b"").unwrap();
    let stored = call(e, "snapshot", Value::Null).unwrap();
    assert_eq!(stored.as_array().unwrap().len(), 2);
    assert_eq!(stored[1]["operation"], "feature.warning");
    assert_eq!(stored[1]["action"], "Degrade");
}

#[test]
fn visitor_failure_preserves_status_and_allows_retry() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let dir = tempfile::tempdir().unwrap();
    let config = json(json!({"directory":dir.path(),"owner":"reader"})).unwrap();
    let calls = AtomicUsize::new(0);
    let peer = Peer::new(move |method, input| {
        assert_eq!(method, "logs.visit");
        assert_eq!(parse::<StoredLog>(input)?.message, "entry");
        match calls.fetch_add(1, Ordering::Relaxed) {
            0 => Err(Error {
                code: 4,
                message: "reader busy".into(),
            }),
            1 => json("invalid"),
            _ => json(true),
        }
    });
    let mut endpoint = open(&config, Some(peer)).unwrap();
    let e = &mut *endpoint;
    call(e, "record", json!({"level":"Info","message":"entry"})).unwrap();
    e.call("flush", b"").unwrap();
    let failure = e.call("visit", b"").unwrap_err();
    assert_eq!(failure.code, 4);
    assert_eq!(failure.message, "reader busy");
    assert_eq!(e.call("visit_reverse", b"").unwrap_err().code, 1);
    assert_eq!(call(e, "visit_reverse", Value::Null).unwrap(), 1);
    assert_eq!(call(e, "visit", Value::Null).unwrap(), 1);
}

#[test]
fn owner_validation_covers_direct_submission_and_open() {
    let dir = tempfile::tempdir().unwrap();
    let config = json(json!({"directory":dir.path()})).unwrap();
    let mut endpoint = open(&config, None).unwrap();
    for owner in [
        "",
        "\n",
        "line\u{2028}separator",
        "paragraph\u{2029}separator",
    ] {
        assert!(open(&json(json!({"owner":owner})).unwrap(), None).is_err());
        let event = json!({"timestamp_ms":1,"plugin":owner,"level":"info","message":"entry"});
        assert_eq!(call(&mut *endpoint, "submit", event).unwrap_err().code, 1);
    }
    assert_eq!(
        call(&mut *endpoint, "snapshot", Value::Null).unwrap(),
        json!([])
    );
}

#[test]
fn shared_writer_keeps_identity_policy_and_lifetime_across_threads() {
    let dir = tempfile::tempdir().unwrap();
    let config = json(json!({"directory":dir.path()})).unwrap();
    let mut original = open(&config, None).unwrap();
    let empty = open(b"{}", None).unwrap();
    assert!(empty.share("logs").is_err());
    assert!(original.share("other").is_err());
    call(&mut *original, "set_minimum_level", json!([5, "warn"])).unwrap();
    let shared = [original.share("logs").unwrap()];
    assert!(with_shared(&shared, || open(&config, None)).is_err());
    let bound = with_shared(&shared, || open(br#"{"owner":"screen"}"#, None)).unwrap();
    let restricted = [bound.share("logs").unwrap()];
    drop(original);
    drop(bound);
    let handle = std::thread::spawn(move || {
        assert!(with_shared(&restricted, || open(br#"{"owner":"other"}"#, None)).is_err());
        let mut resumed = with_shared(&restricted, || open(b"{}", None)).unwrap();
        drop(restricted);
        let e = &mut *resumed;
        assert_eq!(call(e, "status", Value::Null).unwrap()["is_writer"], true);
        call(e, "set_minimum_level", json!([4, "info"])).unwrap();
        call(e, "record", json!({"level":"Info","message":"filtered"})).unwrap();
        call(e, "record", json!({"level":"Warn","message":"visible"})).unwrap();
        let event = json!({"timestamp_ms":1,"plugin":"other","level":"error","message":"imported"});
        assert_eq!(call(e, "submit", event).unwrap_err().code, 1);
        e.call("flush", b"").unwrap();
    });
    handle.join().unwrap();
    let mut reader = with_shared(&shared, || open(b"{}", None)).unwrap();
    drop(shared);
    let records = call(&mut *reader, "snapshot", Value::Null).unwrap();
    assert_eq!(records.as_array().unwrap().len(), 1);
    assert_eq!(records[0]["message"], "visible");
    assert_eq!(records[0]["plugin"], "screen");
}

#[test]
fn retained_logger_can_only_emit_with_its_bound_identity() {
    let dir = tempfile::tempdir().unwrap();
    let config = json(json!({"directory":dir.path(),"owner":"encoder"})).unwrap();
    let mut store = open(&config, None).unwrap();
    assert!(open(b"{}", None).unwrap().share("logger").is_err());
    for name in ["logger", "forwarded_logger"] {
        let sink = store.share(name).unwrap();
        let services = [sink.clone(), store.share("logs").unwrap()];
        assert!(with_shared(&services, || open(b"{}", None)).is_err());
        assert!(with_shared(&services[..1], || open(br#"{"owner":"other"}"#, None)).is_err());
        let mut logger = with_shared(&[sink], || open(b"{}", None)).unwrap();
        for op in [
            "status",
            "snapshot",
            "factory.store",
            "diagnostics.current",
            "submit",
        ] {
            assert_eq!(logger.call(op, b"").unwrap_err().code, 3);
        }
        assert!(logger.share("logs").is_err());
        call(
            &mut *logger,
            "record",
            json!({"level":"Info","message":name}),
        )
        .unwrap();
    }
    store.call("flush", b"").unwrap();
    let events = call(&mut *store, "snapshot", Value::Null).unwrap();
    assert_eq!(events.as_array().unwrap().len(), 2);
    assert_eq!(events[0]["message"], "logger");
    assert_eq!(events[1]["message"], "forwarded_logger");
    assert!(
        events
            .as_array()
            .unwrap()
            .iter()
            .all(|event| event["plugin"] == "encoder")
    );
}
