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
        for kind in ["store", "peer"] {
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
