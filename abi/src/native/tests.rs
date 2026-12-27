use super::*;
use std::path::Path;
fn endpoint(package: &Path, data: &Path, approved: bool) -> Box<dyn Endpoint> {
    let cfg = obj!({"id":"org.example.abi","version":"1.0.0","private_data":data,"bundled_plugins":package});
    let peer = Peer::new(move |m, b| {
        assert_eq!(m, "native.authorize");
        assert_eq!(parse::<serde_json::Value>(b)?["id"], "org.example.abi");
        json(approved)
    });
    open(&json(cfg).unwrap(), Some(peer)).unwrap()
}
const FILTER: &[u8] = br#"{"contract":"video-filter/1","width":2,"height":2,"fps":60,"format":1}"#;
#[test]
fn controls_require_authorization_and_reject_pointers() {
    let package = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let mut n = endpoint(package.path(), data.path(), false);
    for m in ["check_media", "pacing.load", "media.open"] {
        assert!(n.call(m, FILTER).is_err())
    }
    assert_eq!(n.call("selected", br#""video-filter/1""#).unwrap(), b"0");
    let mut n = endpoint(package.path(), data.path(), true);
    assert!(
        n.call("media.open", br#"{"contract":"video-render/1","window":1}"#)
            .is_err()
    );
    assert_eq!(n.call("media.open", FILTER).unwrap(), b"0");
    assert!(n.call("media.filter", &[0; 5]).is_err());
    assert_eq!(n.call("media.filter", &[7; 6]).unwrap(), [7; 6]);
    assert!(n.call("media.disable", b"0").is_err());
    assert_eq!(n.call("generated", b"{}").unwrap(), b"true");
}
#[cfg(target_os = "linux")]
fn compile(root: &Path, source: &str, target: &str) {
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
                source,
                "-o"
            ])
            .arg(root.join(target))
            .status()
            .unwrap()
            .success()
    );
}
#[test]
#[cfg(target_os = "linux")]
fn actual_filter_luma_and_disable() {
    let package = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let root = package.path();
    compile(
        root,
        "client/examples/levels.c",
        "core.video-filter.levels.so",
    );
    std::fs::write(
        root.join("video-filter.json"),
        include_str!("../../../client/examples/video-filter.json"),
    )
    .unwrap();
    let mut n = endpoint(root, data.path(), true);
    let checked = n.call("check_media", &[]).unwrap();
    assert_eq!(
        parse::<serde_json::Value>(&checked).unwrap()[0]["id"],
        "core.video-filter.levels"
    );
    assert_eq!(n.call("media.open", FILTER).unwrap(), b"1");
    assert_eq!(
        n.call("media.filter", &[0, 10, 250, 255, 4, 5]).unwrap(),
        [13, 23, 255, 255, 4, 5]
    );
    n.call("media.disable", b"0").unwrap();
    assert_eq!(n.call("media.active", &[]).unwrap(), b"[]");
    assert_eq!(n.call("media.filter", &[1; 6]).unwrap(), [1; 6]);
}
#[test]
#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
fn actual_pacing_deadline_and_shutdown() {
    let package = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let root = package.path();
    compile(root, "examples/plugin-only/owner_pacing.c", "core.vrr.so");
    std::fs::write(
        root.join("video-pacing.json"),
        br#"{"id":"core.vrr","name":"Pacing","contract":"video-pacing/1","version":"1.0.0"}"#,
    )
    .unwrap();
    let mut n = endpoint(root, data.path(), true);
    for _ in 0..2 {
        n.call("pacing.load", &[]).unwrap();
        assert!(n.call("pacing.plan", b"[{},[1000,1111]]").is_err());
        n.call("pacing.open", b"[60,120,1,1,1,0,1,1000,9950,120,500,1]")
            .unwrap();
        assert_eq!(
            n.call("pacing.plan", b"[{},[1000,1111]]").unwrap(),
            b"[10111,1]"
        );
        assert_eq!(n.call("pacing.timed_slot", &[]).unwrap(), b"[10111]");
        n.call("pacing.reset", &[]).unwrap();
        assert_eq!(n.call("pacing.timed_slot", &[]).unwrap(), b"[0]");
        n.call("pacing.unload", &[]).unwrap();
    }
}
