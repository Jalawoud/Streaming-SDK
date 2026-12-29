//! Check only the host ABI's input-to-level conversion with no log store.
mod auxiliary;

use serde_json::{Value, json};
use std::sync::Arc;
use streaming_abi as _;
use streaming_sdk::{Endpoint, Result, sys::STREAMING_INVALID};

fn bound_scope() -> Result<usize> {
    use streaming_sdk::sys::STREAMING_UNSUPPORTED;
    let mut bridge = Endpoint::open("bridge", b"{}")?;
    let mut domains: Vec<String> = serde_json::from_slice(&bridge.call("domains", &[])?).unwrap();
    domains.sort();
    assert_eq!(domains, ["bridge", "logs", "transport", "updates"]);
    for settings in [
        r#"{"directory":"test"}"#,
        r#"{"database":"test"}"#,
        r#"{"owner":"test"}"#,
        "[]",
    ] {
        let error = Endpoint::open("logs", settings.as_bytes()).unwrap_err();
        assert_eq!(error.code, STREAMING_INVALID as i32);
    }
    let held = Arc::new(());
    let registration = Arc::clone(&held);
    let mut logs = Endpoint::open_with("logs", b"{}", move |_, _| {
        let _ = &registration;
        panic!("unexpected log callback")
    })?;
    assert_eq!(Arc::strong_count(&held), 1);
    let mut expected = String::new();
    let mut denied = 0;
    for row in include_str!("../../contracts/logs.tsv").split_inclusive('\n') {
        let (method, _) = row.split_once('\t').unwrap();
        if matches!(method, "@open" | "parse_log_level") {
            expected.push_str(row);
        } else {
            let error = if let Some(name) = method.strip_prefix("@share.") {
                logs.share(name).unwrap_err()
            } else {
                logs.call(method, &[]).unwrap_err()
            };
            assert_eq!(error.code, STREAMING_UNSUPPORTED as i32, "{method}");
            denied += 1;
        }
    }
    assert_eq!(expected.lines().count(), 2);
    assert_eq!(bridge.call("catalog", b"logs")?, expected.as_bytes());
    logs.close()?;
    bridge.close()?;
    Ok(denied)
}

fn levels() -> Result<Value> {
    let probes = json!([
        "trace", "DEBUG", 2, "warning", "4", "fatal", "off", 7, "bad", false
    ]);
    let mut logs = Endpoint::open("logs", b"{}")?;
    let mut parsed = Vec::new();
    for probe in probes.as_array().unwrap() {
        match logs.call("parse_log_level", &serde_json::to_vec(probe).unwrap()) {
            Ok(value) => parsed.push(serde_json::from_slice::<Value>(&value).unwrap()),
            Err(error) => {
                assert_eq!(error.code, STREAMING_INVALID as i32);
                parsed.push(Value::Null);
            }
        }
    }
    logs.close()?;
    Ok(json!({"levels":parsed}))
}

fn main() -> Result<()> {
    auxiliary::activate(streaming_sdk::abi_version());
    let mut result = levels()?;
    result["excluded"] = bound_scope()?.into();
    auxiliary::send(result);
    Ok(())
}
