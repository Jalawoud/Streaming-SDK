use super::*;
use serde_json::{Value, json as obj};

fn call(endpoint: &mut dyn Endpoint, method: &str, input: &[u8]) -> Value {
    parse(&endpoint.call(method, input).unwrap()).unwrap()
}

#[test]
fn contact_helpers_and_configuration() {
    assert!(open(br#"{"target":"a\nb"}"#, None).is_err());
    assert!(open(br#"{"bounds":[-2147483648,0,1,10]}"#, None).is_err());
    let mut endpoint = open(b"{}", None).unwrap();
    let e = &mut *endpoint;
    assert_eq!(call(e, "phase.ends", br#""cancel_all""#), true);
    assert_eq!(call(e, "phase.ends", br#""buttons""#), false);
    assert_eq!(e.call("phase.ends", br#""unknown""#).unwrap_err().code, 1);
    assert_eq!(call(e, "sample.tilt_axes", br#"{"tilt":45}"#), Value::Null);
    assert_eq!(
        call(e, "sample.tilt_axes", br#"{"tilt":45,"rotation":90}"#),
        obj!([-45, 0])
    );
    assert_eq!(e.call("invalid", b"").unwrap_err().code, 3);
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn shares_only_module_descriptors() {
    let source = open(b"{}", None).unwrap();
    let grants = [
        source.share("module_pointer").unwrap(),
        source.share("module_desktop").unwrap(),
    ];
    assert!(source.share("device").is_err());
    drop(source);
    let mut endpoint = with_shared(&grants, || crate::updates::open(b"{}", None)).unwrap();
    let modules = call(&mut *endpoint, "inventory", b"");
    assert_eq!(modules[0]["id"], sdk::POINTER.id);
    assert_eq!(modules[1]["id"], sdk::DESKTOP.id);
    assert_eq!(modules[1]["contract"], sdk::DESKTOP.contract);
}

#[cfg(any(windows, target_os = "linux"))]
const PEN: &[u8] = br#"{"kind":"pen","slot":1,"phase":"move","touching":true,"eraser":true,
    "buttons":2,"sample":{"x":65535,"y":65535,"pressure":32768,"rotation":90,"tilt":45}}"#;

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn pointer_records_use_fixed_monitor_and_checked_slots() {
    let mut endpoint = open(br#"{"bounds":[-1920,-1080,0,0]}"#, None).unwrap();
    let e = &mut *endpoint;
    for bad in [
        r#"{"kind":"mouse","x":1,"y":2,"bounds":[0,0,1,2]}"#,
        r#"{"kind":"pen","slot":256,"phase":"up","touching":false,"sample":{"x":1,"y":2}}"#,
        r#"{"kind":"touch","slot":1,"phase":"down","touching":true,"sample":{"x":1,"y":2},"tracking":-3}"#,
    ] {
        assert_eq!(
            e.call("pointer.convert", bad.as_bytes()).unwrap_err().code,
            1
        );
    }
    let request = call(e, "pointer.request", PEN);
    assert_eq!(request["bounds"], obj!([-1920, -1080, 0, 0]));
    assert_eq!(request["eraser"], 1);
    assert_eq!(request["kind"], 2);
    assert_eq!(request["phase"], 3);
    let plan = call(e, "pointer.convert", PEN);
    assert_eq!(plan, call(e, "pointer.bundled", PEN));
    #[cfg(target_os = "linux")]
    {
        assert_eq!(plan[10], obj!({"kind":3,"code":26,"value":-45}));
        assert_eq!(plan[11], obj!({"kind":3,"code":27,"value":0}));
    }
    #[cfg(windows)]
    {
        assert_eq!(plan["point"], obj!([-1, -1]));
        assert_eq!(plan["tilt"], obj!([-45, 0]));
        assert_eq!(plan["pressure"], 512);
    }
    let touch = br#"{"kind":"touch","slot":8,"phase":"down","touching":true,
        "sample":{"x":3,"y":4},"primary":[1,2],"tracking":37}"#;
    let request = call(e, "pointer.request", touch);
    assert_eq!(request["rotation"], 65535);
    assert_eq!(request["tilt"], 255);
    let touch = call(e, "pointer.convert", touch);
    #[cfg(target_os = "linux")]
    {
        assert_eq!(touch[1], obj!({"kind":3,"code":47,"value":8}));
        assert_eq!(touch[2], obj!({"kind":3,"code":57,"value":37}));
        assert_eq!(touch[11], obj!({"kind":3,"code":1,"value":2}));
    }
    #[cfg(windows)]
    assert_eq!(touch["pointer"]["id"], 8);
    assert!(e.call("pointer.select", b"").is_err());
    assert_eq!(call(e, "pointer.is_updated", b""), false);
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn authorization_is_per_operation_and_fails_closed() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    const CONFIG: &[u8] = br#"{"target":"seat.2"}"#;
    const ZERO: &[u8] = br#"{"kind":"wheel","x":0,"y":0}"#;
    assert!(
        open(CONFIG, None)
            .unwrap()
            .call("desktop.send", ZERO)
            .is_err()
    );

    let calls = AtomicUsize::new(0);
    let peer = Peer::new(move |method, input| {
        assert_eq!(method, "output.authorize");
        let req: Value = parse(input)?;
        assert_eq!(req["target"], "seat.2");
        assert_eq!(req["operation"], "desktop.send");
        assert_eq!(
            req["details"]["event"],
            obj!({"kind":3,"x":0,"y":0,"down":0,"code":0})
        );
        match calls.fetch_add(1, Ordering::SeqCst) {
            0 => Err(Error::failed("private details")),
            1 => json(obj!({})),
            2 => json(obj!([true])),
            3 => Ok(br#"{"allow":false,"allow":true}"#.to_vec()),
            4 => json(obj!({"allow":false})),
            5 => json(obj!({"allow":true})),
            _ => panic!("unexpected authorization"),
        }
    });
    let mut endpoint = open(CONFIG, Some(peer)).unwrap();
    let e = &mut *endpoint;
    assert!(
        e.call("desktop.send", br#"{"kind":"button","code":6,"down":true}"#)
            .is_err()
    );
    assert_eq!(
        call(
            e,
            "desktop.event",
            br#"{"kind":"key","code":65,"down":true}"#
        ),
        obj!({"kind":0,"code":65,"down":1,"x":0,"y":0})
    );
    for reason in ["callback failed", "invalid", "invalid", "invalid", "denied"] {
        let err = e.call("desktop.send", ZERO).unwrap_err();
        assert!(err.message.contains(reason) && !err.message.contains("private"));
    }
    // Desktop::send explicitly returns before submitting a zero-axis wheel.
    assert_eq!(call(e, "desktop.send", ZERO), Value::Null);
    assert!(e.call("desktop.select", b"").is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn signed_c_providers() {
    use ed25519_dalek::{Signer, SigningKey};
    use sha2::{Digest, Sha256};
    use std::{
        env, fs,
        path::{Path, PathBuf},
        process::Command,
    };
    use streaming_updates::execute;
    const CHILD: &str = "STREAMING_ABI_OUTPUT_TEST";
    let Some(root) = env::var_os(CHILD) else {
        let root = tempfile::tempdir().unwrap();
        let result = Command::new(env::current_exe().unwrap())
            .args(["--exact", "output::tests::signed_c_providers"])
            .env(CHILD, root.path())
            .env("STREAMING_MODULES", root.path().join("pins.json"))
            .output()
            .unwrap();
        assert!(
            result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
            "{} {}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    };
    let root = PathBuf::from(root);
    let pins = root.join("pins.json");
    assert_eq!(
        env::var_os("STREAMING_MODULES").as_deref(),
        Some(pins.as_os_str())
    );
    let config = br#"{"target":"fixture"}"#;
    let peer = Peer::new(|method, _| {
        assert_eq!(method, "output.authorize");
        json(obj!({"allow":true}))
    });
    let mut fallback = open(config, Some(peer.clone())).unwrap();
    let report = call(&mut *fallback, "pointer.select", b"");
    assert_eq!(report["source"], "fallback");
    assert!(report["warning"].is_string());

    // Both entry points are test-only C implementations. Neither sends input.
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../modules/device-output");
    fs::write(
        root.join("pointer.c"),
        r#"
#include "pointer_output.h"
int32_t streaming_pointer_output_v1(const StreamingPointerRequest *r, StreamingPointerResponse *p) {
    p->count = 2;
    p->events[0] = (StreamingPointerEvent){3, r->x ? 0 : 47, 321};
    p->events[1] = (StreamingPointerEvent){3, 1, r->y};
    return 0;
}"#,
    )
    .unwrap();
    assert!(
        Command::new("cc")
            .current_dir(&root)
            .args(["-shared", "-fPIC", "-I"])
            .arg(&source)
            .arg(source.join("tests/desktop.c"))
            .args(["pointer.c", "-o", "test.so"])
            .status()
            .unwrap()
            .success()
    );
    let bytes = fs::read(root.join("test.so")).unwrap();
    let key = SigningKey::from_bytes(&[31; 32]);
    let pin = obj!({"repository":root,"key":hex::encode(key.verifying_key().to_bytes())});
    fs::write(
        pins,
        json(obj!({"host.input.pointer":pin,"host.input.desktop":pin})).unwrap(),
    )
    .unwrap();
    let digest = hex::encode(Sha256::digest(&bytes));
    fs::write(root.join(&digest), &bytes).unwrap();
    for m in [&sdk::POINTER, &sdk::DESKTOP] {
        let manifest = obj!({"id":m.id,"target":m.target,"contract":m.contract,
            "version":"1.0.0","size":bytes.len(),"sha256":digest})
        .to_string();
        let signature = hex::encode(key.sign(manifest.as_bytes()).to_bytes());
        fs::write(
            root.join("latest.json"),
            json(obj!({"manifest":manifest,"signature":signature})).unwrap(),
        )
        .unwrap();
        execute(m, "update").unwrap();
    }
    let mut endpoint = open(config, Some(peer.clone())).unwrap();
    let e = &mut *endpoint;
    for method in ["desktop.select", "pointer.select"] {
        assert_eq!(call(e, method, b"")["source"], "selected");
    }
    assert_eq!(call(e, "pointer.is_updated", b""), true);
    let mouse = br#"{"kind":"mouse","x":10,"y":20}"#;
    assert_eq!(
        call(&mut *fallback, "pointer.convert", mouse)[0]["value"],
        10
    );
    assert_eq!(call(e, "pointer.bundled", mouse)[0]["value"], 10);
    assert!(
        e.call("pointer.convert", br#"{"kind":"mouse","x":0,"y":20}"#)
            .is_err()
    );
    assert_eq!(call(e, "pointer.convert", mouse)[0]["value"], 321);
    let partial = e
        .call("desktop.send", br#"{"kind":"wheel","x":120,"y":120}"#)
        .unwrap_err();
    assert!(partial.message.contains("accepted 1 of 2"));
    for event in [
        r#"{"kind":"key","code":65,"down":true}"#,
        r#"{"kind":"button","code":5,"down":true}"#,
        r#"{"kind":"motion","x":-12,"y":34}"#,
        r#"{"kind":"wheel","x":-120,"y":120}"#,
    ] {
        assert_eq!(call(e, "desktop.send", event.as_bytes()), Value::Null);
    }
    execute(&sdk::POINTER, "rollback").unwrap();
    execute(&sdk::DESKTOP, "rollback").unwrap();
    let release = br#"{"kind":"key","code":65,"down":false}"#;
    assert_eq!(call(e, "desktop.send", release), Value::Null);
    assert_eq!(call(e, "pointer.convert", mouse)[0]["value"], 321);
    let mut fresh = open(config, Some(peer)).unwrap();
    call(&mut *fresh, "pointer.select", b"");
    call(&mut *fresh, "desktop.select", b"");
    assert_eq!(call(&mut *fresh, "pointer.is_updated", b""), false);
    assert_eq!(fresh.call("desktop.send", release).unwrap_err().code, 3);
}

#[cfg(windows)]
#[test]
fn windows_blocks_unapproved_device_operations() {
    let peer = Peer::new(|method, input| {
        assert_eq!(method, "output.authorize");
        let request: Value = parse(input)?;
        match request["operation"].as_str() {
            Some("vhf.candidate") => assert_eq!(request["details"]["index"], 7),
            Some("desktop.submit") => assert_eq!(request["details"]["event"]["kind"], 3),
            _ => panic!("unexpected device request"),
        }
        json(obj!({"allow":false}))
    });
    let mut endpoint = open(br#"{"target":"test"}"#, Some(peer)).unwrap();
    assert!(endpoint.share("module_vhf").is_ok());
    let e = &mut *endpoint;
    assert_eq!(call(e, "vhf.is_updated", b""), false);
    assert!(
        e.call("vhf.candidate", b"7")
            .unwrap_err()
            .message
            .contains("denied")
    );
    assert!(
        e.call("vhf.exchange", b"{}")
            .unwrap_err()
            .message
            .contains("no VHF")
    );
    assert!(e.call("vhf.close", b"").is_err());
    assert!(
        e.call("desktop.submit", br#"{"kind":"wheel","x":0,"y":0}"#)
            .unwrap_err()
            .message
            .contains("denied")
    );
}
