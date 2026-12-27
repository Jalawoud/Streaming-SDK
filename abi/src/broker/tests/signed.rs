//! Public test assets only. Both signatures bind unexecutable fixture bytes
//! to a specific signed User deployment. These tests never approve or run them.
use super::*;
use std::fs;

const PEM: &str = "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAqaWcIDRGQg6bTqTfYS6BVQnvtjca0ihsiASWxBKW3U8=\n-----END PUBLIC KEY-----\n";
const ENCODER: [u8; 64] = [
    251, 17, 215, 72, 161, 67, 5, 204, 3, 151, 174, 207, 19, 218, 45, 162, 123, 245, 87, 248, 144,
    185, 24, 98, 27, 222, 4, 35, 203, 70, 29, 185, 109, 241, 174, 224, 63, 137, 117, 192, 208, 213,
    22, 12, 58, 202, 2, 187, 13, 3, 32, 173, 222, 191, 121, 126, 0, 238, 123, 199, 117, 32, 126, 2,
];
const PROCESS: [u8; 64] = [
    218, 223, 46, 130, 163, 106, 249, 56, 19, 62, 114, 212, 198, 224, 160, 117, 164, 87, 90, 85, 2,
    107, 96, 34, 14, 247, 227, 67, 14, 20, 156, 116, 86, 109, 85, 203, 110, 182, 130, 62, 115, 118,
    154, 223, 160, 51, 247, 96, 0, 121, 244, 78, 0, 10, 144, 208, 195, 143, 62, 59, 123, 24, 46,
    11,
];
fn fixture(root: &std::path::Path, op: &str, sig: &[u8; 64]) -> Value {
    let package = object!({"id":"fixture.test","pinned_key":"publisher.pem","signature":"worker.sig","executable":"worker"});
    let manifest = object!({"version":2,"drivers":[],"privileges":{"level":"user","required":[
        {"interface":"vibeshine.worker","major":1,"operation":op}
    ]}});
    let bytes =
        streaming_host_plugins::package_worker(b"fixture".to_vec(), &json(manifest).unwrap())
            .unwrap();
    fs::write(root.join("worker"), bytes).unwrap();
    fs::write(root.join("worker.sig"), sig).unwrap();
    fs::write(root.join("publisher.pem"), PEM).unwrap();
    fs::write(
        root.join("config.json"),
        json(object!({"package":package})).unwrap(),
    )
    .unwrap();
    object!({"directory":root,"package":package})
}

#[test]
fn approval_distinguishes_playback_and_diagnostic_and_pins_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let signed = fixture(root, "encoder", &ENCODER);
    let mut ep = open(
        &json(object!({"database":root.join("broker.db"),"share_network":true})).unwrap(),
        None,
    )
    .unwrap();
    let ep = &mut *ep;
    let config = object!(root.join("config.json"));
    assert_eq!(
        call(ep, "encoder.package", config.clone())["id"],
        "fixture.test"
    );
    call(ep, "encoder.bind", object!({"signed":signed}));
    let diagnostic = call(ep, "encoder.review", Value::Null);
    call(ep, "encoder.close", Value::Null);
    assert_eq!(
        call(
            ep,
            "encoder.from_config",
            object!({"config":config,"playback":true})
        ),
        "fixture.test"
    );
    fs::write(root.join("worker"), b"altered bytes").unwrap();
    let playback = call(ep, "encoder.review", Value::Null);
    assert_ne!(diagnostic["scope"], playback["scope"]);
    assert_eq!(playback["status"], "pending");
    call(ep, "encoder.attempt", Value::Null);
    assert!(ep.call("encoder.attempt", &[]).is_err());
    assert!(
        call(ep, "encoder.enumerate", Value::Null)
            .get("Err")
            .is_some()
    );
    call(ep, "encoder.end", Value::Null);
    call(ep, "encoder.close", Value::Null);
    assert!(
        ep.call("encoder.bind", &json(object!({"signed":signed})).unwrap())
            .is_err()
    );
}
#[test]
fn assignment_change_needs_new_processor_review() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let signed = fixture(root, "process", &PROCESS);
    let mut ep = open(
        &json(object!({"database":root.join("broker.db")})).unwrap(),
        None,
    )
    .unwrap();
    let ep = &mut *ep;
    let mut args = object!({"signed":signed,"render_node":"/dev/dri/renderD129","resource":"seat.video","format":{"width":1920,"height":1080}});
    let pending = call(ep, "processor.review", args.clone());
    assert_eq!(pending["status"], "pending");
    assert!(ep.call("processor.open", &json(&args).unwrap()).is_err());
    args["resource"] = object!("seat.other");
    assert_ne!(
        call(ep, "processor.review", args)["scope"],
        pending["scope"]
    );
    assert!(ep.call("processor.process", b"{}").is_err());
}
