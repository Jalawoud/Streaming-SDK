use super::*;
use serde_json::Value;

fn with_provider(level: u8, test: impl FnOnce(&mut dyn Endpoint)) {
    let dir = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let root = dir.path();
    let library = root.join("core.controller-source.test.so");
    assert!(
        std::process::Command::new("cc")
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args(["-std=c11", "-shared", "-fPIC", "-I../client/include"])
            .arg(format!("-DLEVEL={level}"))
            .args(["src/native/media/pads/fixture.c", "-o"])
            .arg(library)
            .status()
            .unwrap()
            .success()
    );
    std::fs::write(
        root.join("controller-source.json"),
        br#"{"id":"core.controller-source.test","name":"Pads","contract":"controller-source/1","version":"1.0.0"}"#,
    )
    .unwrap();
    let config = json(obj!({
        "id": "org.example.pads", "version": "1.0.0",
        "bundled_plugins": root, "private_data": data.path(),
    }))
    .unwrap();
    let peer = Peer::new(|name, bytes| {
        assert_eq!(name, "native.authorize");
        json(parse::<Value>(bytes)?["contract"] == "controller-source/1")
    });
    let mut endpoint = open(&config, Some(peer)).unwrap();
    let result = endpoint.call("media.open", br#"{"contract":"controller-source/1"}"#);
    if level == 0 {
        assert!(result.is_err());
    } else {
        assert_eq!(result.unwrap(), b"1");
        test(&mut *endpoint);
        endpoint.call("media.close", b"").unwrap();
    }
}

fn read(endpoint: &mut dyn Endpoint, method: &str, input: &[u8]) -> Value {
    parse(&endpoint.call(method, input).unwrap()).unwrap()
}

#[test]
fn primary_battery_does_not_grant_unadvertised_tails() {
    with_provider(0, |_| unreachable!());
    with_provider(1, |e| {
        assert_eq!(read(e, "media.pad.count", b""), 0);
        assert_eq!(read(e, "media.pad.battery", b"0"), Value::Null);
        let caps = read(e, "media.pad.capabilities", b"");
        assert_eq!(caps["battery"], true);
        assert_eq!(caps["attached"], false);
        assert_eq!(caps["payload"], false);
        assert_eq!(read(e, "media.controllers", b"")[0]["ry"], -99);
        assert_eq!(read(e, "media.pad.count", b""), 3);
        assert_eq!(read(e, "media.pad.battery", b"0"), obj!([3, 255]));
        assert_eq!(read(e, "media.pad.attached", b"0"), true);
        assert_eq!(read(e, "media.pad.attached", b"1"), false);
        assert_eq!(read(e, "media.pad.details", b""), Value::Null);
        assert_eq!(
            e.call("media.pad.feedback", br#"{"kind":0}"#)
                .unwrap_err()
                .code,
            3
        );
    });
}

#[test]
fn telemetry_validation_and_poll_recovery() {
    with_provider(3, |e| {
        let poll = read(e, "media.controllers", b"");
        assert_eq!(poll.as_array().unwrap().len(), 3);
        assert_eq!(poll[0]["family"], 4);
        assert_eq!(read(e, "media.pad.battery", b"1"), obj!([2, 77]));
        assert_eq!(read(e, "media.pad.battery", b"2"), Value::Null);
        assert_eq!(read(e, "media.pad.attached", b"1"), true);
        assert_eq!(read(e, "media.pad.attached", b"2"), false);
        assert_eq!(read(e, "media.pad.attached", b"3"), false);
        assert!(e.call("media.pad.attached", b"16").is_err());
        let details = read(e, "media.pad.details", b"");
        assert_eq!(details["device"], 42);
        assert_eq!(details["contact"][1][2], 0.25);
        assert_eq!(details["sensor"][0][0], -0.5);
        let surface = read(e, "media.pad.surface", b"1");
        assert_eq!(surface["contact"][0][0], 0.75);
        assert_eq!(read(e, "media.pad.surface", b"2"), Value::Null);
        assert!(e.call("media.pad.surface", b"0").is_err());
        let bytes = e.call("media.pad.attributes", b"76").unwrap();
        assert_eq!(bytes.len(), 76);
        assert_eq!(bytes[75], 13);
        for invalid in ["0", "75", "257"] {
            assert!(e.call("media.pad.attributes", invalid.as_bytes()).is_err());
        }

        // The second sample reports bad telemetry. The third overstates the
        // poll count. Ensure neither affects the next good sample.
        e.call("media.controllers", b"").unwrap();
        for (op, input) in [
            ("media.pad.battery", "0"),
            ("media.pad.battery", "1"),
            ("media.pad.details", ""),
            ("media.pad.surface", "1"),
            ("media.pad.attached", "2"),
        ] {
            assert_eq!(e.call(op, input.as_bytes()).unwrap_err().code, 2);
        }
        assert!(e.call("media.controllers", b"").is_err());
        assert_eq!(read(e, "media.pad.count", b""), 0);
        assert_eq!(read(e, "media.pad.battery", b"1"), Value::Null);
        e.call("media.controllers", b"").unwrap();
        assert_eq!(read(e, "media.pad.battery", b"1"), obj!([2, 77]));
        e.call("media.reset", b"").unwrap();
        assert_eq!(read(e, "media.pad.count", b""), 0);
        assert_eq!(read(e, "media.pad.details", b""), Value::Null);
        e.call("media.controllers", b"").unwrap();
        assert_eq!(read(e, "media.pad.count", b""), 3);
        e.call("media.disable", b"0").unwrap();
        assert_eq!(read(e, "media.pad.count", b""), 0);
        assert!(e.call("media.pad.battery", b"0").is_err());
    });
}

#[test]
fn scalar_effects_and_complete_payloads_reach_correct_callback() {
    for level in [2, 3] {
        with_provider(level, |e| {
            let caps = read(e, "media.pad.capabilities", b"");
            assert_eq!(caps["payload"], level == 3);
            e.call("media.controllers", b"").unwrap();
            for effect in [
                r#"{"kind":0}"#,
                r#"{"kind":1,"low":7,"high":8}"#,
                r#"{"kind":2,"high":42}"#,
                r#"{"kind":5,"duration_ms":250}"#,
                r#"{"kind":6,"low":2,"high":120}"#,
            ] {
                e.call("media.pad.feedback", effect.as_bytes()).unwrap();
            }
            for invalid in [
                r#"{"kind":3}"#,
                r#"{"kind":5,"duration_ms":251}"#,
                r#"{"kind":6,"low":0}"#,
            ] {
                assert!(e.call("media.pad.feedback", invalid.as_bytes()).is_err());
            }
            let payload = |kind: u32, len| {
                let mut data = json(obj!({"kind":kind,"sequence":9})).unwrap();
                data.push(b'\n');
                data.resize(data.len() + len, 3);
                data
            };
            for (kind, len) in [(1, 1), (3, 0), (3, 3), (3, 964), (4, 65536)] {
                assert!(e.call("media.pad.payload", &payload(kind, len)).is_err());
            }
            e.call("media.pad.payload", &payload(3, 960)).unwrap();
            let wide = e.call("media.pad.payload", &payload(4, 4096));
            if level == 2 {
                assert_eq!(wide.unwrap_err().code, 1);
                e.call("media.pad.payload", &payload(4, 1)).unwrap();
            } else {
                wide.unwrap();
            }
            // The C provider sets one bit only after checking each effect.
            assert_eq!(read(e, "media.pad.details", b"")["buttons"], 0b1111111);
        });
    }
}
