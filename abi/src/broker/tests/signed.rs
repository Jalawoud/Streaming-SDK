//! Public test assets only. Both signatures bind unexecutable fixture bytes
//! to a specific signed User deployment. These tests never approve or run them.
use super::*;
use std::fs;

const PEM: &str = "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAxFW403XWbIvbElrQ8B3XMTajNbqS6bE6AmJeP8jXfdI=\n-----END PUBLIC KEY-----\n";
const ENCODER: [u8; 64] = [
    93, 151, 27, 237, 209, 183, 32, 114, 40, 147, 243, 234, 21, 97, 154, 81, 24, 48, 250, 248, 17,
    112, 186, 74, 239, 210, 187, 224, 4, 33, 25, 77, 177, 130, 141, 13, 14, 63, 70, 214, 121, 8,
    120, 216, 164, 165, 110, 144, 192, 253, 119, 108, 238, 162, 249, 70, 192, 214, 0, 102, 145,
    246, 35, 13,
];
const PROCESS: [u8; 64] = [
    0, 127, 199, 42, 148, 86, 166, 148, 5, 116, 200, 49, 15, 128, 119, 176, 93, 172, 138, 58, 89,
    49, 73, 145, 209, 83, 152, 52, 176, 231, 199, 150, 43, 13, 201, 141, 91, 226, 100, 250, 157, 8,
    187, 153, 224, 122, 126, 160, 137, 142, 247, 136, 69, 186, 219, 89, 252, 69, 197, 204, 82, 190,
    112, 3,
];
fn fixture(root: &std::path::Path, op: &str, sig: &[u8; 64]) -> Value {
    let package = object!({"id":"fixture.test","pinned_key":"publisher.pem","signature":"worker.sig","executable":"worker"});
    let manifest = object!({"version":2,"drivers":[],"privileges":{"level":"user","required":[
        {"interface":"streaming.worker","major":1,"operation":op}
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
