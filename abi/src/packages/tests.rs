use super::*;
use std::fs;

// Public test fixture for inert "example bytes", signed once offline.
const PEM: &str = "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAGW9Hmv4TPLxc2/NdKkbLEzjilRmpkOPthrqX0Hpw3Uc=\n-----END PUBLIC KEY-----\n";
const SIG: [u8; 64] = [
    170, 62, 25, 57, 146, 119, 253, 166, 201, 227, 83, 246, 131, 235, 58, 59, 228, 122, 207, 178,
    93, 37, 8, 105, 219, 88, 99, 190, 111, 245, 103, 110, 149, 96, 108, 198, 66, 27, 9, 196, 178,
    182, 234, 230, 169, 210, 160, 106, 31, 66, 154, 13, 255, 177, 108, 204, 188, 64, 230, 202, 114,
    206, 193, 14,
];
const DIGEST: &str = "5d27230d2a5f2e71fd9496d567494dc93262f101b4215046e18b0145ef121e41";

fn call(e: &mut Box<dyn Endpoint>, name: &str, body: Value) -> Value {
    parse(&e.call(name, &json(body).unwrap()).unwrap()).unwrap()
}

#[test]
fn verifies_pinned_images_and_forgets_stale_selection() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path();
    let key = dir.join("public.pem");
    let image = dir.join("worker");
    let signature = dir.join("signature");
    fs::write(&key, PEM).unwrap();
    fs::write(&image, b"example bytes").unwrap();
    fs::write(&signature, SIG).unwrap();
    let config = json(
        json!({"files":{"id":"example","pinned_key":key,"executable":image,"signature":signature}}),
    )
    .unwrap();
    let mut ep = open(&config, None).unwrap();
    assert_eq!(call(&mut ep, "permissions.list", Value::Null), json!([]));
    assert_eq!(
        ep.call("permissions.decide_local", b"{}").unwrap_err().code,
        3
    );
    assert_eq!(
        ep.call("database.remove_module_data", b"null")
            .unwrap_err()
            .code,
        3
    );
    assert_eq!(
        call(&mut ep, "module.inspect_files", Value::Null)["artifact"],
        DIGEST
    );
    assert!(ep.call("module.metadata", b"").is_err());
    assert_eq!(
        call(&mut ep, "module.verify_files", Value::Null)["artifact"],
        DIGEST
    );
    let dep = json!({"id":"linux.vibeshine-drm","requirement":"optional"});
    call(&mut ep, "database.record_driver_dependencies", json!([dep]));
    assert_eq!(
        call(&mut ep, "database.driver_dependencies", Value::Null)[0]["dependency"],
        dep
    );
    fs::write(image, b"changed").unwrap();
    assert!(ep.call("module.verify_files", b"").is_err());
    assert!(ep.call("module.metadata", b"").is_err());
    let bytes = [SIG.as_slice(), b"example bytes"].concat();
    ep.call("module.verify", &bytes).unwrap();
    assert_eq!(
        call(&mut ep, "module.metadata", Value::Null)["artifact"],
        DIGEST
    );
    assert!(
        ep.call("module.package", b"{\"version\":1,\"drivers\":[]}\nbytes")
            .unwrap()
            .starts_with(b"bytes")
    );
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn signed_selection_and_wrong_image_recovery() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path();
    let file = dir.join("bundle.json");
    fs::write(dir.join("publisher.pem"), PEM).unwrap();
    fs::write(&file,json(json!({"pinned_key":"publisher.pem","updates":{"version":"1.0.0","repository":"example/tool","directory":"data"}})).unwrap()).unwrap();
    let mut ep = open(
        &json(json!({"bundle":{"id":"example","config":file}})).unwrap(),
        None,
    )
    .unwrap();
    assert_eq!(call(&mut ep, "update.bundle", Value::Null)["id"], "example");
    let release = json!({"version":"1.0.1","sha256":DIGEST,"proof":"fa74dfb45015fce13a74ea4dd4dec97418b16a9b549badded5c7af6e1421e53683498d27d128cf41a9822392a691aa356a6edc4eea6d8245e15f9d44959b0500"});
    assert_eq!(
        call(&mut ep, "update.verify_release", release.clone())["version"],
        "1.0.1"
    );
    assert!(ep.call("update.verify_release", b"{}").is_err());
    assert!(ep.call("update.newer", b"").is_err());
    call(&mut ep, "update.verify_release", release);
    assert!(ep.call("update.stage", b"wrong image").is_err());
    ep.call("update.stage", b"example bytes").unwrap();
    assert_eq!(
        call(&mut ep, "update.downloaded", Value::Null)["version"],
        "1.0.1"
    );
    call(&mut ep, "update.install", Value::Null);
    let installed = call(&mut ep, "update.installed_bundle", Value::Null);
    assert_eq!(
        fs::read(installed.as_str().unwrap()).unwrap(),
        b"example bytes"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn graph_binds_caller_and_checks_grants_before_callback() {
    let t = tempfile::tempdir().unwrap();
    let file = t.path().join("session.json");
    let mut graph = json!({"providers":[{"builtin":"demo","interface":"example.math","major":1}]});
    if fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .any(|s| s.starts_with("Uid:\t0\t"))
    {
        graph["worker_account"] = json!({"uid":65534,"gid":65534});
    }
    fs::write(&file, json(graph).unwrap()).unwrap();
    let config = json!({"session":{"path":file,"caller":"hostapp","grants":[{"interface":"example.math","major":1,"operation":"inc"}],
        "builtins":[{"name":"demo","descriptor":{"id":"example.math","major":1,"minor":0,"operations":["inc","skip"]}}]}});
    let mut ep=open(&json(config).unwrap(),Some(Peer::new(|method,input|{
        assert_eq!(method,"demo.provider.call");
        let v:Value=parse(input)?;
        assert_eq!(v["caller"],"builtin:hostapp");
        assert_eq!(v["operation"],"inc");
        json(json!({"decision":{"disposition":"Fulfilled"},"result":{"Ok":v["input"].as_u64().unwrap()+1}}))
    }))).unwrap();
    assert_eq!(
        call(&mut ep, "session.release_lock", Value::Null),
        json!({})
    );
    call(&mut ep, "session.load", Value::Null);
    let request = |op: &str| json!({"interface":{"id":"example.math","major":1,"min_minor":0},"operation":op,"input":41});
    assert!(
        call(&mut ep, "session.service.call", request("skip"))
            .get("Err")
            .is_some()
    );
    assert_eq!(
        call(&mut ep, "session.service.call", request("inc")),
        json!({"Ok":42})
    );
    call(&mut ep, "session.close", Value::Null);
    assert!(
        ep.call("session.provider_owner", br#"["example.math",1]"#)
            .is_err()
    );
}
