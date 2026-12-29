use super::*;
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

#[test]
fn peer_routes_and_extensions() {
    // A pacing stack is exclusive across the process. Keep this fixture
    // independent of playback tests running on the other test threads.
    if std::env::var_os("STREAMING_ABI_PACING_CHILD").is_none() {
        assert!(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "native::pacing::tests::peer_routes_and_extensions",
                    "--nocapture"
                ])
                .env("STREAMING_ABI_PACING_CHILD", "1")
                .status()
                .unwrap()
                .success()
        );
        return;
    }
    let package = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    assert!(
        std::process::Command::new("cc")
            .current_dir(sdk)
            .args([
                "-std=c11",
                "-shared",
                "-fPIC",
                "-DREPLACEMENT",
                "-Iclient/include",
                "abi/src/native/graph.c",
                "-o"
            ])
            .arg(package.path().join("core.vrr.so"))
            .status()
            .unwrap()
            .success()
    );
    std::fs::write(
        package.path().join("video-pacing.json"),
        br#"{"id":"core.vrr","name":"Pacing","contract":"video-pacing/1","version":"1.0.0",
        "liveSettings":["lead_us"],"settings":[{"key":"lead_us","kind":"integer",
        "label":"Lead","min":1,"max":8000,"default":3750}]}"#,
    )
    .unwrap();
    let cfg = obj!({"id":"org.example.pacing","version":"1.0.0","private_data":data.path(),"bundled_plugins":package.path()});
    let events = Arc::new(Mutex::new(Vec::new()));
    let records = events.clone();
    let peer = Peer::new(move |method, input| match method {
        "native.authorize" => json(true),
        "native.pacing.clock" => match parse::<u64>(input)? {
            0 => json(()),
            13 => Ok(b"invalid clock".to_vec()),
            _ => json((-8, 3, 7)),
        },
        "native.pacing.label" | "native.pacing.line" => {
            let args: serde_json::Value = parse(input)?;
            if method == "native.pacing.label" && args[1] == 66 {
                return Err(Error::failed("canvas closed"));
            }
            records.lock().unwrap().push((method.to_string(), args));
            Ok(vec![])
        }
        _ => Err(Error::unsupported()),
    });
    let mut n = open(&json(cfg).unwrap(), Some(peer)).unwrap();
    n.call("pacing.load", &[]).unwrap();
    assert!(n.call("pacing.clock_peer", b"true").is_err());
    let params = b"[60,120,1,1,1,0,1,1000,9950,120,500,1]";
    n.call("pacing.open", params).unwrap();
    let caps: serde_json::Value = parse(&n.call("pacing.capabilities", &[]).unwrap()).unwrap();
    assert!(caps.as_object().unwrap().values().all(|b| b == true));
    n.call("pacing.clock_peer", b"true").unwrap();
    assert_eq!(
        n.call("pacing.capture_base", b"[100]").unwrap(),
        b"[92,0,3,7,0,0,0]"
    );
    assert_eq!(
        n.call("pacing.capture_base", b"[0]").unwrap(),
        b"[0,0,0,0,0,0,0]"
    );
    assert!(n.call("pacing.capture_base", b"[13]").is_err());
    assert_eq!(
        n.call("pacing.capture_window", b"[100]").unwrap(),
        b"[92,0,3,7,0,0,0,1,1,2,3,4]"
    );
    n.call("pacing.clock_peer", b"false").unwrap();
    assert_eq!(
        n.call("pacing.capture_base", b"[100]").unwrap(),
        b"[0,0,0,0,0,0,0]"
    );
    n.call("pacing.clock_peer", b"true").unwrap();
    n.call("pacing.clock", b"null").unwrap();
    assert_eq!(
        n.call("pacing.capture_base", b"[100]").unwrap(),
        b"[0,0,0,0,0,0,0]"
    );
    let hud: serde_json::Value = parse(&n.call("pacing.hud", b"[100,1]").unwrap()).unwrap();
    assert_eq!(hud["text"], "Sample 100");
    assert_eq!(hud["stats"][3], 50);
    assert_eq!(hud["stats"][5], 100);
    let snapshot = n.call("pacing.snapshot", b"[100,0]").unwrap();
    assert_eq!(
        n.call("pacing.effective_plan", &snapshot).unwrap(),
        json(&hud["stats"]).unwrap()
    );
    assert!(n.call("pacing.hud", b"[13,0]").is_err());
    assert!(n.call("pacing.hud", b"[100,0,65537]").is_err());
    let short: serde_json::Value = parse(&n.call("pacing.hud", b"[100,0,4]").unwrap()).unwrap();
    assert_eq!(short["text"], "Sam");
    assert_eq!(
        n.call("pacing.score", b"[123]").unwrap(),
        b"[2,1,0,0,123,0,0,0,0]"
    );
    assert!(n.call("pacing.score", b"[0]").is_err());
    assert_eq!(n.call("pacing.repaint_stats", &[]).unwrap(), b"[3,1,-6,2]");
    n.call("pacing.gpu_service", b"[100,120,200]").unwrap();
    assert_eq!(n.call("pacing.queue_horizon", b"[30]").unwrap(), b"[250]");
    assert_eq!(n.call("pacing.repair_needed", &[]).unwrap(), b"[1]");
    n.call("pacing.timed_ready", b"[1,120,200,30,300]").unwrap();
    assert_eq!(n.call("pacing.intended_interval", &[]).unwrap(), b"[80]");
    let detail: serde_json::Value = parse(&n.call("pacing.detail", &[]).unwrap()).unwrap();
    assert_eq!(detail["submitted_us"], 80);
    assert_eq!(detail["buffer_us"], 3750);
    assert_eq!(detail["correction_us"], -450);
    assert!(
        n.call("pacing.apply_setting", br#"["lead_us",8001]"#)
            .is_err()
    );
    assert!(
        n.call("pacing.apply_setting", br#"["undeclared",10]"#)
            .is_err()
    );
    assert_eq!(
        n.call("pacing.apply_setting", br#"["lead_us",500]"#)
            .unwrap(),
        b"true"
    );
    let detail: serde_json::Value = parse(&n.call("pacing.detail", &[]).unwrap()).unwrap();
    assert_eq!(detail["buffer_us"], 500);
    assert_eq!(n.call("pacing.graph_peer", b"0").unwrap(), b"0");
    assert_eq!(n.call("pacing.graph_peer", b"1").unwrap(), b"1");
    assert_eq!(
        events.lock().unwrap().as_slice(),
        &[
            (
                "native.pacing.label".to_owned(),
                obj!(["sample", 80, 12, 0])
            ),
            (
                "native.pacing.line".to_owned(),
                obj!([-1, 2, 3, 4, 1193046, 2])
            )
        ]
    );
    assert_eq!(
        n.call("pacing.propose", b"[{},[1,2,1,66,4,0]]").unwrap(),
        b"[66,1]"
    );
    assert_eq!(
        n.call("pacing.graph_peer", b"1").unwrap_err().message,
        "canvas closed"
    );
    assert_eq!(events.lock().unwrap().len(), 2);
    n.call("pacing.reset", &[]).unwrap();
    assert_eq!(n.call("pacing.graph_peer", b"1").unwrap(), b"1");
    n.call("pacing.clock_peer", b"true").unwrap();
    n.call("pacing.close", &[]).unwrap();
    n.call("pacing.open", params).unwrap();
    assert_eq!(
        n.call("pacing.capture_base", b"[100]").unwrap(),
        b"[0,0,0,0,0,0,0]"
    );
    n.call("pacing.unload", &[]).unwrap();
}
