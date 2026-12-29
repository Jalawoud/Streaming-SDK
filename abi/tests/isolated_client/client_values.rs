//! The embedded ABI links only client-values. The owner supplies no grants.
mod auxiliary;

use serde_json::{Value, json};
use std::sync::Arc;
use streaming_abi as _;
use streaming_sdk::{
    Endpoint, Result,
    sys::{STREAMING_FAILED, STREAMING_INVALID, STREAMING_UNSUPPORTED},
};

fn bound_scope() -> Result<usize> {
    let mut bridge = Endpoint::open("bridge", b"{}")?;
    let mut domains: Vec<String> = serde_json::from_slice(&bridge.call("domains", &[])?).unwrap();
    domains.sort();
    assert_eq!(
        domains,
        [
            "bridge",
            "client",
            "cooperative",
            "transport",
            "updates",
            "viewer"
        ]
    );
    for config in [
        r#"{"deferred":true}"#,
        r#"{"clock":true}"#,
        r#"{"cancellation":true}"#,
        r#"{"id":"app","name":"test"}"#,
        r#"{"private_data":"profile"}"#,
        r#"{"providers":[]}"#,
        r#"{"snapshot":{"state":"_SERVER_FREE","app":0,"paired_session_control":false,"paired":true}}"#,
        "[]",
    ] {
        assert_eq!(
            Endpoint::open("client", config.as_bytes())
                .unwrap_err()
                .code,
            STREAMING_INVALID as i32
        );
    }
    let held = Arc::new(());
    let registration = Arc::clone(&held);
    let mut client = Endpoint::open_with("client", b"{}", move |_, _| {
        let _ = &registration;
        panic!("unexpected client callback")
    })?;
    assert_eq!(Arc::strong_count(&held), 1);
    let mut expected = String::new();
    let mut denied = 0;
    for row in include_str!("../../contracts/client.tsv").split_inclusive('\n') {
        let (method, _) = row.split_once('\t').unwrap();
        if matches!(
            method,
            "@open" | "version" | "mode" | "presentation" | "session_action"
        ) {
            expected.push_str(row);
        } else {
            let error = if let Some(name) = method.strip_prefix("@share.") {
                client.share(name).unwrap_err()
            } else {
                client.call(method, &[]).unwrap_err()
            };
            assert_eq!(error.code, STREAMING_UNSUPPORTED as i32, "{method}");
            denied += 1;
        }
    }
    assert_eq!(expected.lines().count(), 5);
    assert_eq!(bridge.call("catalog", b"client")?, expected.as_bytes());
    assert_eq!(
        client
            .call("session_action", b"[42,false]")
            .unwrap_err()
            .code,
        STREAMING_INVALID as i32
    );
    client.close()?;
    bridge.close()?;
    Ok(denied)
}

fn versions() -> Result<Value> {
    let key = "streaming_client_runtime::RUNTIME_VERSION";
    let mut bridge = Endpoint::open("bridge", b"{}")?;
    let constants: Value =
        serde_json::from_slice(&bridge.call("constants", key.as_bytes())?).unwrap();
    let mut viewer = Endpoint::open("viewer", b"{}")?;
    let mut client = Endpoint::open("client", b"{}")?;
    let runtime: String = serde_json::from_slice(&client.call("version", &[])?).unwrap();
    let linked: String = serde_json::from_slice(&viewer.call("runtime.version", &[])?).unwrap();
    assert_eq!(runtime, linked);
    assert_eq!(constants, json!({(key):runtime}));
    client.close()?;
    viewer.close()?;
    bridge.close()?;
    Ok(json!(runtime))
}

fn decisions() -> Result<Value> {
    let mut actions = Vec::new();
    for (state, app, paired, request, success) in [
        ("_SERVER_FREE", 0, false, "[42,false]", true),
        ("_SERVER_BUSY", 42, false, "[42,null]", true),
        ("_SERVER_BUSY", 42, true, "[42,true]", true),
        ("_SERVER_FREE", 0, false, "[42,true]", false),
        ("_SERVER_BUSY", 42, false, "[42,false]", false),
        ("_SERVER_BUSY", 41, false, "[42,null]", false),
        ("_SERVER_FREE", 42, false, "[42,null]", false),
    ] {
        let status = json!({"snapshot":{"state":state,"app":app,"paired_session_control":paired}});
        let mut client = Endpoint::open("client", &serde_json::to_vec(&status).unwrap())?;
        let reply = client.call("session_action", request.as_bytes());
        if success {
            actions.push(serde_json::from_slice::<Value>(&reply?).unwrap());
        } else {
            assert_eq!(reply.unwrap_err().code, STREAMING_FAILED as i32);
        }
        assert_eq!(
            client.call("stream_app", b"{}").unwrap_err().code,
            STREAMING_UNSUPPORTED as i32
        );
        client.close()?;
    }
    Ok(json!(actions))
}

fn video() -> Result<Value> {
    let mut client = Endpoint::open("client", b"{}")?;
    let mode: Value = serde_json::from_slice(&client.call("mode", br#""1280x720x60""#)?).unwrap();
    let plan = json!({"presentation":"windowed,1,1","vrr":true,"latency":"--ultra-low-latency"});
    let policy: Value =
        serde_json::from_slice(&client.call("presentation", &serde_json::to_vec(&plan).unwrap())?)
            .unwrap();
    let bad =
        br#"{"presentation":"windowed,1,1","vrr":true,"latency":"--fixed-composition-control"}"#;
    assert_eq!(
        client.call("presentation", bad).unwrap_err().code,
        STREAMING_INVALID as i32
    );
    assert_eq!(
        client.call("mode", br#""8192x8192x60""#).unwrap_err().code,
        STREAMING_INVALID as i32
    );
    client.close()?;
    Ok(json!({"mode":mode,"policy":policy}))
}

fn main() -> Result<()> {
    auxiliary::activate(streaming_sdk::abi_version());
    auxiliary::send(
        json!({"excluded":bound_scope()?,"runtime":versions()?,"decisions":decisions()?,"video":video()?}),
    );
    Ok(())
}
