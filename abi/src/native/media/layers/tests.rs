use super::*;

const OPEN: &[u8] = br#"{"contract":"video-filter/1","width":2,"height":2,"format":1,"fps":60}"#;

fn fixture(mode: &str) -> (tempfile::TempDir, Box<dyn Endpoint>) {
    let root = tempfile::tempdir().unwrap();
    let package = root.path().join("plugins");
    std::fs::create_dir(&package).unwrap();
    std::fs::create_dir(root.path().join("data")).unwrap();
    assert!(
        std::process::Command::new("cc")
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args([
                "-std=c11",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-shared",
                "-fPIC",
                "-I../client/include",
            ])
            .arg(format!("-D{mode}"))
            .args(["src/native/media/layers/provider.c", "-o"])
            .arg(package.join("core.video-filter.test.so"))
            .status()
            .unwrap()
            .success()
    );
    std::fs::write(
        package.join("video-filter.json"),
        br#"{"id":"core.video-filter.test","contract":"video-filter/1","name":"Test","version":"1.0.0"}"#,
    ).unwrap();
    let config = json(obj!({
        "id": "org.example.layers", "version":"1.0.0", "private_data": root.path().join("data"),
        "bundled_plugins": package,
    }))
    .unwrap();
    let peer = Peer::new(|m, _| {
        assert_eq!(m, "native.authorize");
        json(true)
    });
    (root, crate::native::open(&config, Some(peer)).unwrap())
}

fn offer(frame: &[u8], capacity: u32) -> Vec<u8> {
    let mut data =
        json(obj!({"index":0,"accepted_us":100,"interval_us":80,"capacity":capacity})).unwrap();
    data.push(b'\n');
    data.extend_from_slice(frame);
    data
}

fn filtered(n: &mut dyn Endpoint, tag: u32) -> Vec<u8> {
    n.call("media.metadata", &json(obj!({"tags":[tag,0,0,0]})).unwrap())
        .unwrap();
    n.call("media.filter", &[0, 0, 0, 0, 40, 50]).unwrap()
}

#[test]
fn layer_slots_preserve_the_original_picture_and_only_run_once() {
    let (_root, mut n) = fixture("SCHEDULED");
    assert_eq!(n.call("media.open", OPEN).unwrap(), b"1");
    let caps: serde_json::Value =
        parse(&n.call("media.layer.capabilities", b"0").unwrap()).unwrap();
    assert_eq!(
        caps,
        obj!({"viewport":true,"schedule":true,"extra":true,"submitted":true,"redraw":false})
    );
    assert!(n.call("media.layer.viewport", b"1").is_err());
    let frame = filtered(n.as_mut(), 42);
    assert_eq!(
        n.call("media.layer.viewport", b"0").unwrap(),
        b"[0.0,0.0,0.5,1.0,0.0,0.0,1.0,1.0]"
    );
    assert_eq!(n.call("media.layer.redraw", b"[0,1]").unwrap(), b"false");
    let data = offer(&frame, 4);
    n.call("media.layer.submitted", b"[0,false,false]").unwrap();
    assert!(n.call("media.layer.schedule", &data).is_err());
    n.call("media.layer.submitted", b"[0,false,true]").unwrap();
    assert!(
        n.call("media.layer.schedule", &data[..data.len() - 1])
            .is_err()
    );
    assert!(
        n.call("media.layer.schedule", &offer(&frame, 4097))
            .is_err()
    );
    for (start, interval) in [(u64::MAX, 1), (0, 0)] {
        let mut invalid =
            json(obj!({"index":0,"accepted_us":start,"interval_us":interval})).unwrap();
        invalid.push(b'\n');
        invalid.extend_from_slice(&frame);
        assert_eq!(
            n.call("media.layer.schedule", &invalid).unwrap_err().code,
            1
        );
    }
    assert_eq!(n.call("media.layer.schedule", &data).unwrap(), b"[20,60]");
    assert!(n.call("media.layer.schedule", &data).is_err());
    for bad in [b"[0,0,119]", b"[0,2,120]", b"[1,0,120]"] {
        assert!(n.call("media.layer.extra", bad).is_err());
    }
    assert_eq!(
        n.call("media.layer.extra", b"[0,0,120]").unwrap(),
        [44, 0, 120, 42, 40, 50]
    );
    assert!(n.call("media.layer.extra", b"[0,0,125]").is_err());
    n.call("media.layer.submitted", b"[0,true,false]").unwrap();
    assert_eq!(
        n.call("media.layer.extra", b"[0,1,179]").unwrap(),
        [45, 0, 179, 42, 40, 50]
    );
    assert!(n.call("media.layer.extra", b"[0,1,179]").is_err());
    n.call("media.layer.submitted", b"[0,true,true]").unwrap();
    assert_eq!(filtered(n.as_mut(), 42)[1], 27);
}

#[test]
fn expired_skipped_discarded_and_reset_slots_are_never_replayed() {
    let (_root, mut n) = fixture("SCHEDULED");
    n.call("media.open", OPEN).unwrap();
    let data = offer(&filtered(n.as_mut(), 42), 4);
    for (method, input) in [
        ("media.layer.discard", b"".as_slice()),
        ("media.reset", b""),
        ("media.metadata", b"{}"),
        ("media.filter", &[0; 6]),
        ("media.layer.submitted", b"[0,false,false]"),
    ] {
        n.call("media.layer.submitted", b"[0,false,true]").unwrap();
        n.call("media.layer.schedule", &data).unwrap();
        n.call(method, input).unwrap();
        assert!(n.call("media.layer.extra", b"[0,0,120]").is_err());
    }
    n.call("media.layer.submitted", b"[0,false,true]").unwrap();
    n.call("media.layer.schedule", &data).unwrap();
    assert!(
        n.call("media.layer.extra", b"[0,0,160]")
            .unwrap()
            .is_empty()
    );
    assert!(
        n.call("media.layer.extra", b"[0,1,180]")
            .unwrap()
            .is_empty()
    );
    n.call("media.layer.submitted", b"[0,false,true]").unwrap();
    n.call("media.layer.schedule", &data).unwrap();
    assert!(
        n.call("media.layer.extra", b"[0,0,180]")
            .unwrap()
            .is_empty()
    );
    assert!(n.call("media.layer.extra", b"[0,1,160]").is_err());
    n.call("media.layer.submitted", b"[0,false,true]").unwrap();
    n.call("media.layer.schedule", &data).unwrap();
    assert_eq!(n.call("media.layer.extra", b"[0,1,160]").unwrap()[0], 45);
    n.call("media.disable", b"0").unwrap();
    assert!(n.call("media.layer.capabilities", b"0").is_err());
}

#[test]
fn malformed_provider_results_fail_without_leaving_an_old_plan() {
    let (_root, mut n) = fixture("SCHEDULED");
    n.call("media.open", OPEN).unwrap();
    for tag in 1..=8 {
        let data = offer(&filtered(n.as_mut(), tag), 2);
        n.call("media.layer.submitted", b"[0,false,true]").unwrap();
        let result = n.call("media.layer.schedule", &data);
        if tag < 7 {
            assert_eq!(result.unwrap_err().code, 2);
        } else {
            result.unwrap();
            let extra = n.call("media.layer.extra", b"[0,0,120]");
            if tag == 7 {
                assert!(extra.unwrap().is_empty());
            } else {
                assert_eq!(extra.unwrap_err().code, 2);
            }
        }
        assert!(n.call("media.layer.extra", b"[0,0,120]").is_err());
    }
    let data = offer(&filtered(n.as_mut(), 9), 1);
    assert_eq!(n.call("media.layer.viewport", b"0").unwrap_err().code, 2);
    n.call("media.layer.submitted", b"[0,false,true]").unwrap();
    assert_eq!(n.call("media.layer.schedule", &data).unwrap(), b"[]");
}

#[test]
fn unadvertised_callbacks_are_never_used() {
    let (_root, mut n) = fixture("LEGACY");
    n.call("media.open", OPEN).unwrap();
    let caps: serde_json::Value =
        parse(&n.call("media.layer.capabilities", b"0").unwrap()).unwrap();
    assert!(caps.as_object().unwrap().values().all(|v| v == false));
    assert_eq!(n.call("media.layer.viewport", b"0").unwrap(), b"null");
    let frame = filtered(n.as_mut(), 42);
    n.call("media.layer.submitted", b"[0,false,true]").unwrap();
    assert_eq!(
        n.call("media.layer.schedule", &offer(&frame, 4))
            .unwrap_err()
            .code,
        3
    );
    assert_eq!(filtered(n.as_mut(), 42)[1], 0);
}

#[test]
fn redraw_and_invalid_v2_tails() {
    for mode in ["SHORT", "UNPAIRED"] {
        let (_root, mut n) = fixture(mode);
        assert!(n.call("check_media", &[]).is_err());
    }
    let (_root, mut n) = fixture("REDRAW");
    n.call("media.open", OPEN).unwrap();
    assert_eq!(n.call("media.layer.redraw", b"[0,0]").unwrap(), b"false");
    assert_eq!(n.call("media.layer.redraw", b"[0,1]").unwrap(), b"true");
    assert_eq!(n.call("media.layer.redraw", b"[0,2]").unwrap_err().code, 2);
    let data = offer(&filtered(n.as_mut(), 42), 4);
    n.call("media.layer.submitted", b"[0,false,true]").unwrap();
    assert_eq!(n.call("media.layer.schedule", &data).unwrap_err().code, 3);
}
