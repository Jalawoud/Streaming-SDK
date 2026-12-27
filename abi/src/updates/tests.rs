use super::*;
use std::{fs, process::Command};

#[test]
fn rejects_invalid_requests() {
    assert!(open(br#"{"package_root":"relative"}"#, None).is_err());
    let mut endpoint = open(b"{}", None).unwrap();
    assert_eq!(
        endpoint
            .call("library_format", b"invalid")
            .unwrap_err()
            .code,
        1
    );
    assert_eq!(endpoint.call("unknown", b"").unwrap_err().code, 3);
    assert!(
        endpoint
            .call("execute", br#"{"action":"update","id":"unknown"}"#)
            .is_err()
    );
    assert_eq!(
        endpoint.call("target", b"").unwrap(),
        json(sdk::TARGET).unwrap()
    );
}

#[test]
fn registration_and_inventory() {
    // Channel registration is immutable process state. Don't modify the test runner's
    // settings or allow an operator's configured repository into this fixture.
    let Ok(mode) = std::env::var("STREAMING_ABI_TEST_REGISTRATION") else {
        for mode in ["host", "override", "client"] {
            let mut process = Command::new(std::env::current_exe().unwrap());
            process
                .args(["--exact", "updates::tests::registration_and_inventory"])
                .env("STREAMING_ABI_TEST_REGISTRATION", mode)
                .env_remove("STREAMING_MODULAR_HOST")
                .env_remove("STREAMING_MODULES");
            if mode == "override" {
                process.env("STREAMING_MODULES", "invalid");
            }
            let result = process.output().unwrap();
            assert!(
                result.status.success(),
                "{mode}: {} {}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        }
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let file = format!("test.{}", std::env::consts::DLL_EXTENSION);
    let component = json!({"id":"test","contract":"app/1","bundled":"1.0.0","file":file,
            "digest":"5f54f8244fb5743d7369678d162fb8459dd4d6cd628139ca22f4ae2ec240ba6f"});
    fs::write(dir.join("components.json"), json([&component]).unwrap()).unwrap();
    fs::create_dir(dir.join("bundled")).unwrap();
    fs::create_dir(dir.join("active")).unwrap();
    let config = json(json!({"package_root": dir})).unwrap();
    let mut endpoint = open(&config, None).unwrap();
    let channels = json!({"repository":"Test/Package","keys":{"stable":"a".repeat(64),"pre-release":"b".repeat(64),"canary":"c".repeat(64)},
         "modules":[{"id":"test","contract":"app/1","targets":[sdk::TARGET]}]});
    let (method, registration) = if mode == "client" {
        if !cfg!(feature = "managers") {
            assert_eq!(endpoint.call("register_client", b"{}").unwrap_err().code, 3);
            return;
        }
        assert!(
            endpoint
                .call(
                    "register_client",
                    &json(json!({"id":"../other","private_data":dir,"channels":channels})).unwrap()
                )
                .is_err()
        );
        (
            "register_client",
            json!({"id":"fixture","private_data":dir,"channels":channels}),
        )
    } else {
        (
            "register_channels",
            json!({"path":dir.join("channels.json"),"channels":channels}),
        )
    };
    let request = json(registration).unwrap();
    if mode == "override" {
        assert_eq!(endpoint.call(method, &request).unwrap(), b"false");
        return;
    }
    assert!(
        endpoint
            .call(
                "register_channels",
                &json(json!({"path":dir.join("channels.json"),"channels":{}})).unwrap()
            )
            .is_err()
    );
    assert_eq!(endpoint.call(method, &request).unwrap(), b"true");
    assert!(endpoint.call(method, &request).is_err());
    assert_eq!(endpoint.call("sources_enabled", b"").unwrap(), b"true");
    assert_eq!(endpoint.call("configured", br#""test""#).unwrap(), b"true");
    let status = endpoint
        .call("run", br#"{"app":"host","action":"status"}"#)
        .unwrap();
    let report: Value = parse(&status).unwrap();
    assert_eq!(report["modules"][0]["selected"], "1.0.0");
    assert_eq!(report["channel"], "stable");
    assert_eq!(endpoint.call("selected", br#""test""#).unwrap(), b"null");
    let active = dir.join("active").join(&file);
    let bundled = dir.join("bundled").join(&file);
    fs::write(&bundled, b"damaged").unwrap();
    assert!(endpoint.call("prepare", br#""test""#).is_err());
    assert!(!active.exists());
    fs::write(&bundled, b"bundled test bytes").unwrap();
    endpoint.call("prepare", br#""test""#).unwrap();
    assert_eq!(fs::read(&active).unwrap(), b"bundled test bytes");
    if mode == "client" {
        assert!(dir.join("fixture/plugins").is_dir());
    }
}
