use super::*;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

#[test]
fn hooks_order_transformation_terminal_and_error() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let log = events.clone();
    let peer = Peer::new(move |name, bytes| {
        log.lock().unwrap().push(name.to_owned());
        match (name, bytes) {
            ("viewer.hook.before", b"skip") => Ok(vec![0]),
            ("viewer.hook.before", b"malformed") => Ok(vec![2, 1]),
            ("viewer.hook.before", b"lost") => Err(Error::failed("surface lost")),
            ("viewer.hook.before", b"input") => Ok(vec![3, 0, 255]),
            ("viewer.hook.pass", [0, 255]) => Ok(vec![2]),
            ("viewer.present", [0, 255]) => Ok(vec![1]),
            _ => panic!("unexpected call"),
        }
    });
    let mut endpoint = open(br#"{"hooks":["before","pass"]}"#, Some(peer)).unwrap();
    assert_eq!(endpoint.call("present", b"skip").unwrap(), [0]);
    assert_eq!(endpoint.call("present", b"malformed").unwrap_err().code, 2);
    assert_eq!(
        endpoint.call("present", b"lost").unwrap_err().message,
        "surface lost"
    );
    assert_eq!(endpoint.call("present", b"input").unwrap(), [1]);
    assert_eq!(
        *events.lock().unwrap(),
        [
            "viewer.hook.before",
            "viewer.hook.before",
            "viewer.hook.before",
            "viewer.hook.before",
            "viewer.hook.pass",
            "viewer.present"
        ]
    );
}

#[test]
fn timing_keeps_missing_metrics_and_u64() {
    let mut endpoint = open(b"{}", None).unwrap();
    let snapshot = json!({"contract":CONTRACT,"observed_us":u64::MAX,"epoch":1,"presenter":"dxgi-standard","stream_fps":60,"output_mode_hz":120,"buffer_busy_skips":0});
    let result = endpoint
        .call("timing.snapshot", &json(&snapshot).unwrap())
        .unwrap();
    let result: Value = parse(&result).unwrap();
    assert_eq!(result["observed_us"], u64::MAX);
    assert!(result["capture_latency"].is_null());
    assert_eq!(
        endpoint.call("timing.layout", b"").unwrap(),
        [100, 6, 10, 11, 0, 0]
    );
    let layout=br#"{"contract":"stats-layout/1","scale_percent":130,"rows":["flip_minus_target","cpu_prepare"]}"#;
    assert_eq!(
        endpoint.call("timing.layout", layout).unwrap(),
        [130, 2, 4, 0, 0, 0]
    );
    assert_eq!(
        endpoint
            .call("timing.layout", &[b' '; 4097])
            .unwrap_err()
            .code,
        1
    );
}

#[test]
fn checks_local_action_and_remote_feature() {
    let contract = json!({"provider":"studio","feature":"review","client":"core.review","version":2,"namespace":"review"});
    let menu = json!({"contract":contract,"source":"mix","actions":[{"id":"try","label":"Review the mix","primary":true,"target":"mix","focused":false}],"message":"","configure":false});
    let mut invalid = menu.clone();
    invalid["actions"][0]["port"] = json!(5000);
    let menu_data = json(&menu).unwrap();
    let peer = Peer::new(move |name, input| {
        assert_eq!(name, "viewer.actions.describe");
        let data: Value = parse(input)?;
        assert_eq!(data["feature"]["id"], "review");
        Ok(menu_data.clone())
    });
    let mut endpoint = open(&json(json!({"contract":contract})).unwrap(), Some(peer)).unwrap();
    assert_eq!(
        endpoint
            .call("actions.valid", &json(invalid).unwrap())
            .unwrap(),
        b"false"
    );
    let mut request = json!({"feature":{"provider":"studio","id":"review","client":"core.review","version":2,"capability":"mix"},"settings":{}});
    let answer = endpoint
        .call("actions.describe", &json(&request).unwrap())
        .unwrap();
    assert_eq!(parse::<Value>(&answer).unwrap()["source"], "mix");
    request["settings"] = Value::Null;
    assert_eq!(
        endpoint
            .call("actions.describe", &json(&request).unwrap())
            .unwrap_err()
            .code,
        2
    );
    request["feature"]["id"] = json!("other");
    assert_eq!(
        endpoint
            .call("actions.describe", &json(&request).unwrap())
            .unwrap(),
        b"null"
    );
}

#[test]
fn resolves_dependencies_without_duplicate_keys() {
    let mut endpoint = open(b"{}", None).unwrap();
    let manifest=br#"{"plugins":{"a":{"source":"https://github.com/acme/a","version":"1.2.3","dependencies":{"https://github.com/acme/b":"^1"}},"b":{"source":"https://github.com/acme/b","version":"1.0.0"}},"query":["a","b"]}"#;
    let out: Value = parse(&endpoint.call("plugins.resolve", manifest).unwrap()).unwrap();
    assert_eq!(out["plan"]["order"], json!(["b", "a"]));
    assert_eq!(out["depends"], true);
    assert_eq!(endpoint.call("plugins.resolve",br#"{"plugins":{"a":{"source":"https://github.com/acme/a","version":"1.2.3"},"a":{"source":"https://github.com/acme/b","version":"1.0.0"}}}"#).unwrap_err().code,1);
}

#[test]
fn plugin_metadata_checks_preserve_canonicalization_and_constraints() {
    let mut endpoint = open(b"{}", None).unwrap();
    let mut run = |name: &str, input: Value| -> Value {
        parse(&endpoint.call(name, &json(input).unwrap()).unwrap()).unwrap()
    };
    let url = "https://github.com/Studio/HUD";
    let canonical = "https://github.com/studio/hud";
    assert_eq!(run("plugins.canonical", json!(url)), canonical);
    assert_eq!(
        run(
            "plugins.repository",
            json!(format!("{url}/blob/main/hud.json"))
        ),
        url
    );
    assert_eq!(run("plugins.matches", json!(["^1", "1.2.3"])), true);
    let links = run(
        "plugins.links",
        json!({"source":url,"version":"1.2.3","dependencies":{"https://github.com/studio/draw":"^1"}}),
    );
    let inspected = run("plugins.inspect", json!([links, "hud", false, canonical]));
    assert_eq!(inspected["valid"], true);
    assert_eq!(inspected["identifies"], true);
    assert_eq!(
        inspected["all"],
        json!([["https://github.com/studio/draw", "^1", false]])
    );
    let pin = run(
        "plugins.pin",
        json!({"source":url,"version":"1.2.3","commit":"A".repeat(40),"sha256":"B".repeat(64)}),
    );
    assert_eq!(pin["source"], canonical);
    assert_eq!(pin["commit"], "a".repeat(40));
    let request = format!("{url}/releases/latest/download/index.json");
    assert_eq!(
        run(
            "plugins.release_redirect",
            json!([
                request,
                request,
                format!("{url}/releases/download/v1.2/index.json")
            ])
        ),
        true
    );
}

#[test]
fn metadata_construction_is_separate_from_validation() {
    let mut viewer = open(b"{}", None).unwrap();
    let invalid = br#"{"source":"https://github.com/SDK/renderer","version":"malformed"}"#;
    assert_eq!(
        viewer.call("plugins.validate", invalid).unwrap_err().code,
        1
    );
    let links = viewer.call("plugins.dependencies", invalid).unwrap();
    let links: Value = parse(&links).unwrap();
    assert_eq!(links["source"], "https://github.com/SDK/renderer");
    assert_eq!(
        viewer
            .call(
                "plugins.validate",
                br#"{"source":"https://github.com/SDK/renderer","version":"1.0.0"}"#
            )
            .unwrap(),
        b"null"
    );

    let report = br#"{"source":"https://github.com/SDK/renderer/blob/main/index.json","requirement":"^2","optional":true,"status":"pending review"}"#;
    let status: Value = parse(&viewer.call("plugins.status", report).unwrap()).unwrap();
    assert_eq!(
        status["releases"],
        "https://github.com/SDK/renderer/releases"
    );
    assert_eq!(status["status"], "pending review");
    assert!(status["version"].is_null());
    assert_eq!(
        viewer
            .call("plugins.unique", br#"{"a":1,"a":2}"#)
            .unwrap_err()
            .code,
        1
    );
    assert_eq!(
        viewer
            .call("plugins.unique", br#"{"b":0,"a":[2]}"#)
            .unwrap(),
        br#"{"a":[2],"b":0}"#
    );
}

#[test]
fn strict_layout_rejects_empty_input_and_recovers() {
    let mut viewer = open(b"{}", None).unwrap();
    assert_eq!(viewer.call("timing.layout.parse", b"").unwrap_err().code, 1);
    let layout = br#"{"contract":"stats-layout/1","scale_percent":125,"rows":["compact_vrr"]}"#;
    assert_eq!(
        viewer.call("timing.layout.parse", layout).unwrap(),
        [125, 10, 0, 0, 0, 0]
    );
    assert_eq!(
        viewer.call("timing.contract", b"").unwrap(),
        json(CONTRACT).unwrap()
    );
    #[cfg(feature = "client")]
    assert_eq!(
        viewer.call("runtime.version", b"").unwrap(),
        json(streaming_client_runtime::RUNTIME_VERSION).unwrap()
    );
}
