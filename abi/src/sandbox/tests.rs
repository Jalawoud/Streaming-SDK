use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[cfg(feature = "host-managers")]
#[test]
fn native_selection_needs_matching_package_scope_and_separate_local_consent() -> Result<()> {
    use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
    use sha2::{Digest, Sha256};
    use streaming_host_plugins::{package_worker, signing_message};
    let key = SigningKey::from_bytes(&[17; 32]);
    let public = key.verifying_key();
    let publisher_pem = public.to_public_key_pem(Default::default()).unwrap();
    let owner = format!(
        "publisher:{}:fixture",
        hex::encode(Sha256::digest(public.as_bytes()))
    );
    let request = json!({"level":"root"});
    let manifest = json(json!({"version":2,"drivers":[],"privileges":request}))?;
    let package = package_worker(b"inert test bytes".to_vec(), &manifest).unwrap();
    let signature = key
        .sign(&signing_message("fixture", &package).unwrap())
        .to_bytes()
        .to_vec();
    let approval = json!({"level":"root","owner":owner,"revision":3,
        "artifact":hex::encode(Sha256::digest(&package)),"operations":[]});
    let settings =
        json!({"services":true, "scoped":{"id":"example.service","major":1,"min_minor":0}});
    let trust = json!({"publisher_pem":publisher_pem,"signature":signature});
    let config = json!({"policy":{"sandbox":settings},"native":trust});
    assert!(open(&json(&config)?, None).is_err());
    let decisions = Arc::new(AtomicUsize::new(0));
    let reviewed = decisions.clone();
    let peer = Peer::new(move |method, bytes| match method {
        "sandbox.refresh" => json(reviewed.load(Ordering::Relaxed) < 2),
        "sandbox.native_image" => Ok(package.clone()),
        "sandbox.authorize_native" => {
            let review: Value = parse(bytes)?;
            assert_eq!(review["activation"]["owner"], owner);
            assert_eq!(review["request"]["level"], "root");
            let scope = if reviewed.fetch_add(1, Ordering::Relaxed) == 0 {
                json!("wrong deployment")
            } else {
                review["activation"]["scope"].clone()
            };
            json(json!({"approved":true, "scope":scope,
                "approval":review["activation"]["snapshot"]}))
        }
        _ => panic!("unexpected callback {method}"),
    });
    assert!(open(&json(json!({"native":trust}))?, Some(peer.clone())).is_err());
    let mut e = open(&json(config)?, Some(peer))?;
    let e = e.as_mut();
    let scope = empty(e, "resources")?["scope"].clone();
    let mut selection = json!({"scope":"wrong deployment","approval":approval,"request":request});
    assert!(call(e, "activate_native", selection.clone()).is_err());
    selection["scope"] = scope;
    call(e, "activate_native", selection)?;
    assert!(empty(e, "spawn").is_err());
    assert!(e.call("spawn_native", b"raw bytes").is_err());
    assert_eq!(
        empty(e, "spawn_native").unwrap_err().message,
        "native startup authorization denied"
    );
    assert_eq!(decisions.load(Ordering::Relaxed), 1);
    assert!(empty(e, "activation").is_err());
    // The second review matches, but the host withdraws approval before
    // the platform launcher can start even this inert fixture.
    assert!(empty(e, "spawn_native").is_err());
    assert_eq!(decisions.load(Ordering::Relaxed), 2);
    assert_eq!(empty(e, "status")?["active"], false);
    assert!(empty(e, "activation").is_err());
    Ok(())
}

fn call(endpoint: &mut dyn Endpoint, method: &str, value: Value) -> Result<Value> {
    parse(&endpoint.call(method, &json(value)?)?)
}

fn empty(endpoint: &mut dyn Endpoint, method: &str) -> Result<Value> {
    parse(&endpoint.call(method, b"")?)
}

fn worker(name: &str) -> Value {
    json!({"interface":WORKER_INTERFACE,"major":WORKER_MAJOR,"operation":name})
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires a C compiler, bubblewrap, seccomp and Linux user namespaces"]
fn encoder_receives_a_dedicated_descriptor_and_no_raw_bypass() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("fixture");
    let receiver = std::net::UdpSocket::bind("127.0.0.1:0")?;
    receiver.set_read_timeout(Some(Duration::from_secs(2)))?;
    let target = receiver.local_addr()?;
    let status = std::process::Command::new("cc")
        .arg(format!("-DLOOPBACK_PORT=\"{}\"", target.port()))
        .args([
            "-std=c11",
            "-Wall",
            "-Wextra",
            "-Werror",
            concat!(env!("CARGO_MANIFEST_DIR"), "/src/sandbox/encoder_fixture.c"),
            "-o",
        ])
        .arg(&path)
        .status()?;
    assert!(status.success());
    let image = std::fs::read(path)?;
    let data = dir.path().join("record");
    std::fs::write(&data, b"ok")?;
    let calls = Arc::new(AtomicUsize::new(0));
    let access = calls.clone();
    let peer = Peer::new(move |method, bytes| match method {
        "sandbox.image" => Ok(image.clone()),
        "sandbox.file_check" => {
            let request: Value = parse(bytes)?;
            assert_eq!(request["activation"]["owner"], "example.test");
            assert_eq!(request["operation"], worker("file.read.record"));
            json(access.fetch_add(1, Ordering::Relaxed) > 0)
        }
        _ => Err(Error::unsupported()),
    });
    let mut endpoint = open(
        &json(json!({
            "resources":{"encoder_channel":{"timeout_ms":5000},"file_check":true,
                         "network":[{"name":"media","transport":"udp","peer":target}]},
            "policy":{"rules":[{"operation":worker("encoder"),"access":"ordinary"},
                               {"operation":worker("network"),"access":"ordinary"},
                               {"operation":worker("file.read.record"),"access":"ordinary"}],
                      "sandbox":{"files":[{"name":"record","path":data,"access":"read"}]}}
        }))?,
        Some(peer),
    )?;
    let e = endpoint.as_mut();
    let review = empty(e, "resources")?;
    call(
        e,
        "activate",
        activate(review["scope"].clone(), review["operations"].clone()),
    )?;
    if let Err(err) = empty(e, "spawn") {
        panic!("{err} {:?}", empty(e, "diagnostics"));
    }
    assert_eq!(empty(e, "activation")?["confirmed"], true);
    let mut packet = [0; 2];
    assert_eq!(receiver.recv(&mut packet)?, 2);
    assert_eq!(packet, *b"ok");
    let audit = empty(e, "network_audit")?;
    assert_eq!(audit[0]["plugin"], "example.test");
    assert!(audit[0]["audit_id"].as_u64().is_some_and(|id| id > 0));
    // One denial, then checks before and after the successful read.
    assert_eq!(calls.load(Ordering::Relaxed), 3);
    assert_eq!(empty(e, "encoder.descriptor")?["id"], "vibeshine.encoder");
    assert!(e.call("write", b"raw bypass").is_err());
    assert!(e.call("processor.process", b"{}").is_err());
    assert_eq!(empty(e, "encoder.enumerate")?, json!({"Ok":[]}));
    empty(e, "revoke")?;
    assert!(empty(e, "encoder.descriptor").is_err());
    empty(e, "retire")?;
    Ok(())
}

fn activate(scope: Value, operations: Value) -> Value {
    json!({"owner":"example.test", "revision":2, "scope":scope,
        "request":{"required":operations}, "approved":operations})
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires an operator-selected Linux i915 render node and bubblewrap"]
fn processor_handshake_and_invalid_frame_retirement() -> Result<()> {
    use std::os::fd::AsRawFd;
    let Ok(node) = std::env::var("STREAMING_TEST_I915_NODE") else {
        eprintln!("Set STREAMING_TEST_I915_NODE to test an installed i915 render node");
        return Ok(());
    };
    // The SDK's initial processor request must be echoed before any frame is
    // handed off. This fixture never receives a frame or opens a GPU device.
    let peer = Peer::new(|method, _| {
        assert_eq!(method, "sandbox.image");
        Ok(std::fs::read("/usr/bin/cat")?)
    });
    let mut endpoint = open(
        &json(json!({
            "resources":{"processor":{"render_node":node, "format":{"width":16,"height":16},"timeout_ms":5000}},
            "policy":{"rules":[{"operation":worker("process"),"access":"user_only"}]}
        }))?,
        Some(peer),
    )?;
    let e = endpoint.as_mut();
    let config = empty(e, "resources")?;
    call(
        e,
        "activate",
        activate(config["scope"].clone(), config["operations"].clone()),
    )?;
    if let Err(err) = empty(e, "spawn") {
        panic!("{err} {:?}", empty(e, "diagnostics"));
    }
    assert_eq!(empty(e, "activation")?["confirmed"], true);
    let ordinary = std::fs::File::open("/dev/null")?;
    let surface = json!({"fd":ordinary.as_raw_fd(),"fence":ordinary.as_raw_fd()});
    assert!(
        call(
            e,
            "processor.process",
            json!({"input":surface,"output":surface,
               "sequence":1,"timestamp_ns":2,"timeout_ms":50})
        )
        .is_err()
    );
    assert_eq!(empty(e, "active")?, false);
    empty(e, "retire")?;
    Ok(())
}

#[test]
fn local_approval_retains_policy_gates_and_one_way_revocation() -> Result<()> {
    let read = json!({"interface":"example.files","major":1,"operation":"read"});
    let mut e = open(
        &json(json!({"policy":{"rules":[
            {"operation":read,"access":"ordinary"}, {"operation":worker("settings"),"access":"ordinary"}
        ]}}))?,
        None,
    )?;
    let e = e.as_mut();
    assert!(empty(e, "active").is_err());
    assert!(
        call(
            e,
            "activate_local",
            json!({"owner":"example.test","scope":"session",
        "grants":{"level":"user","revision":2,"operations":[worker("encoder")]}})
        )
        .is_err()
    );
    let grants = json!({"level":"user","revision":2,"operations":[read,worker("settings")]});
    let local = json!({"owner":"example.test","scope":"session","grants":grants});
    assert_eq!(call(e, "activate_local", local.clone())?, true);
    let status = empty(e, "status")?;
    assert_eq!(status["snapshot"], grants);
    assert_eq!(status["owner"], "example.test");
    assert_eq!(status["level"], "user");
    assert_eq!(call(e, "allows", read.clone())?, true);
    let interface = json!({"id":"example.files","major":1,"min_minor":0});
    assert_eq!(
        call(
            e,
            "permits",
            json!({"kind":"resolve","interface":interface})
        )?,
        true
    );
    assert_eq!(
        call(
            e,
            "permits",
            json!({"kind":"invoke","interface":interface,"operation":"write"})
        )?,
        false
    );
    assert_eq!(
        call(
            e,
            "permits",
            json!({"kind":"worker","operation":"settings"})
        )?,
        true
    );
    assert_eq!(
        call(
            e,
            "permits",
            json!({"kind":"invoke","interface":{
        "id":WORKER_INTERFACE,"major":WORKER_MAJOR,"min_minor":0},"operation":"settings"})
        )?,
        false
    );
    assert!(
        call(
            e,
            "permits",
            json!({"kind":"worker","operation":"unsafe\nname"})
        )
        .is_err()
    );
    assert!(empty(e, "spawn").is_err());
    assert_eq!(empty(e, "revoke")?, true);
    assert_eq!(empty(e, "refresh")?, false);
    assert_eq!(call(e, "allows", read)?, false);
    assert!(call(e, "activate_local", local).is_err());
    Ok(())
}

#[test]
fn refresh_failure_revokes_the_same_broker_gate() -> Result<()> {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let peer = Peer::new(move |method, bytes| {
        assert_eq!(method, "sandbox.refresh");
        let request: Value = parse(bytes)?;
        assert_eq!(request["owner"], "example.test");
        assert_eq!(request["scope"], "session");
        assert_eq!(request["revision"], 2);
        match seen.fetch_add(1, Ordering::Relaxed) {
            0 => json(true),
            _ => Ok(b"missing approval".to_vec()),
        }
    });
    let mut e = open(br#"{"refresh":true}"#, Some(peer))?;
    let e = e.as_mut();
    assert!(
        call(
            e,
            "activate_local",
            json!({"owner":"example.test","scope":"session"})
        )
        .is_err()
    );
    call(e, "activate", activate(json!("session"), json!([])))?;
    assert_eq!(empty(e, "refresh")?, true);
    assert!(empty(e, "spawn").is_err());
    assert_eq!(empty(e, "status")?["active"], false);
    assert_eq!(empty(e, "refresh")?, false);
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    let report = empty(e, "diagnostics")?;
    assert_eq!(report["entries"][0]["operation"], "worker.refresh");
    assert_eq!(report["entries"][0]["action"], "FailOperation");
    Ok(())
}

#[test]
fn private_channel_selection_changes_the_approval_scope() -> Result<()> {
    let mut previous = json!("unbound");
    for channel in ["services", "state", "settings"] {
        let mut endpoint = open(&json(json!({"policy":{"sandbox":{(channel):true}}}))?, None)?;
        let e = endpoint.as_mut();
        let scope = empty(e, "resources")?["scope"].clone();
        assert!(scope.is_string());
        assert!(call(e, "activate", activate(previous, json!([]))).is_err());
        call(e, "activate", activate(scope.clone(), json!([])))?;
        previous = scope;
    }
    Ok(())
}

#[test]
fn isolated_scope_pins_names_and_file_identities() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let data = temp.path().join("demo");
    std::fs::write(&data, b"data")?;
    let mut e = open(
        &json(json!({
            "resources":{"file_check":true},
            "policy":{"sandbox":{
                "files":[{"name":"data","path":data,"access":"read"}],
                "peers":[{"name":"media","transport":"udp","peer":"127.0.0.1:48719"}]
            }}
        }))?,
        None,
    )?;
    let e = e.as_mut();
    let review = empty(e, "resources")?;
    assert_eq!(review["paths"]["data"], json!(data));
    assert_eq!(
        review["operations"],
        json!([worker("network.udp.media"), worker("file.read.data")])
    );
    assert!(call(e, "activate", activate(json!("other"), json!([]))).is_err());
    call(e, "activate", activate(review["scope"].clone(), json!([])))?;
    assert_eq!(empty(e, "network_audit")?, json!([]));
    Ok(())
}

#[test]
fn diagnostics_keep_loss_counts_and_recover_after_delivery() -> Result<()> {
    use host::logging::{Failure, FailureAction};
    let log = resources::Log::default();
    let logger = log.logger("example.provider");
    assert!(
        logger
            .record(Failure::new(
                "encoder.open",
                FailureAction::FailOperation,
                ""
            ))
            .is_err()
    );
    for i in 0..260 {
        logger.record(
            Failure::new(
                "encoder.open",
                FailureAction::FailOperation,
                "operation unavailable",
            )
            .with_audit_id(i + 1),
        )?;
    }
    let output: Value = parse(&log.drain()?)?;
    assert_eq!(output["dropped"], 4);
    assert_eq!(output["entries"][0]["audit_id"], 5);
    logger.info("provider recovered")?;
    let delivery: Value = parse(&log.drain()?)?;
    assert_eq!(delivery["dropped"], 0);
    assert_eq!(delivery["entries"][0]["message"], "provider recovered");
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn network_requires_one_review_model_and_an_exact_grant() -> Result<()> {
    let peers = json!([{"name":"media","transport":"udp","peer":"127.0.0.1:41717"}]);
    for incompatible in [
        json!({"peers":peers}),
        json!({"services":true,"scoped":{"id":"example.service","major":1,"min_minor":0}}),
    ] {
        let config = json!({"policy":{"sandbox":incompatible},"resources":{"network":peers}});
        assert!(open(&json(config)?, None).is_err());
    }
    let invalid =
        json!({"resources":{"network":[{"name":"media","transport":"udp","peer":"0.0.0.0:0"}]}});
    assert!(open(&json(invalid)?, None).is_err());
    let peer = Peer::new(|_, _| panic!("image request without an approved network"));
    let mut endpoint = open(&json(json!({"resources":{"network":peers}}))?, Some(peer))?;
    let e = endpoint.as_mut();
    let review = empty(e, "resources")?;
    assert_eq!(review["operations"], json!([worker("network")]));
    assert!(
        review["scope"]
            .as_str()
            .unwrap()
            .contains("127.0.0.1:41717")
    );
    assert!(call(e, "activate", activate(json!("other"), json!([]))).is_err());
    call(e, "activate", activate(review["scope"].clone(), json!([])))?;
    assert!(empty(e, "spawn").unwrap_err().message.contains("network"));
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn devices_require_distinct_grants_and_bound_scope_before_image_delivery() -> Result<()> {
    let node = "/dev/dri/renderD128";
    let processor =
        json!({"render_node":node,"format":{"width":1920,"height":1080},"timeout_ms":500});
    for invalid in [
        json!({"gpu":"/tmp/device"}),
        json!({"gpu":node,"encoder":{"render_node":node}}),
        json!({"processor":processor,"encoder_channel":{"timeout_ms":200}}),
        json!({"processor":processor,"gpu":node}),
        json!({"encoder_channel":{"timeout_ms":0}}),
    ] {
        assert!(open(&json(json!({"resources":invalid}))?, None).is_err());
    }
    let peer = Peer::new(|_, _| panic!("ungranted device must not reach the image callback"));
    let mut e = open(
        &json(json!({
            "resources":{"gpu":node,"encoder_channel":{"timeout_ms":100}},
            "policy":{"rules":[{"operation":worker("gpu"),"access":"ordinary"}]}
        }))?,
        Some(peer),
    )?;
    let e = e.as_mut();
    let review = empty(e, "resources")?;
    assert_eq!(
        review["operations"],
        json!([worker("gpu"), worker("encoder")])
    );
    assert!(call(e, "activate", activate(json!("not-bound"), json!([]))).is_err());
    call(
        e,
        "activate",
        activate(review["scope"].clone(), json!([worker("gpu")])),
    )?;
    assert!(empty(e, "spawn").unwrap_err().message.contains("encoder"));
    assert!(e.call("spawn", b"raw executable").is_err());
    assert!(empty(e, "spawn_native").is_err());
    assert!(call(e, "select_account", json!({"uid":0,"gid":1})).is_err());
    assert_eq!(
        call(e, "select_account", json!({"uid":9,"gid":9}))?["uid"],
        9
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires bubblewrap, seccomp and Linux user namespaces"]
fn live_monitor_withdraws_io_without_an_explicit_refresh() -> Result<()> {
    use std::sync::atomic::AtomicBool;
    let current = Arc::new(AtomicBool::new(true));
    let approval = current.clone();
    let peer = Peer::new(move |method, _| match method {
        "sandbox.refresh" => json(approval.load(Ordering::Acquire)),
        "sandbox.image" => Ok(std::fs::read("/usr/bin/cat")?),
        _ => Err(Error::unsupported()),
    });
    let mut endpoint = open(br#"{"refresh":true}"#, Some(peer))?;
    let e = endpoint.as_mut();
    call(e, "activate", activate(json!("session"), json!([])))?;
    empty(e, "spawn")?;
    assert_eq!(empty(e, "active")?, true);
    current.store(false, Ordering::Release);
    let deadline = Instant::now() + Duration::from_secs(5);
    while empty(e, "active")? == true && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(empty(e, "status")?["active"], false);
    current.store(true, Ordering::Release);
    assert_eq!(empty(e, "refresh")?, false);
    assert!(e.call("write", b"late").is_err());
    assert!(e.call("read", b"").is_err());
    empty(e, "retire")?;
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires bubblewrap, seccomp and Linux user namespaces"]
fn isolated_echo_and_deadline_retirement() -> Result<()> {
    let peer = Peer::new(|method, input| {
        assert_eq!(method, "sandbox.image");
        let approval: Value = parse(input)?;
        assert_eq!(
            approval["snapshot"],
            json!({"level":"user","revision":1,"operations":[]})
        );
        Ok(std::fs::read("/usr/bin/cat")?)
    });
    let mut e = open(b"{}", Some(peer))?;
    let e = e.as_mut();
    call(
        e,
        "activate_local",
        json!({"owner":"example.echo","scope":"session"}),
    )?;
    empty(e, "spawn")?;
    assert!(empty(e, "spawn").is_err());
    e.call("write", b"ok")?;
    let mut out = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while out.len() < 2 && Instant::now() < deadline {
        out.extend(e.call("read", b"")?);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(out, b"ok");
    empty(e, "confirm")?;
    assert_eq!(empty(e, "activation")?["confirmed"], true);
    empty(e, "close_input")?;
    let status = call(e, "retire", json!({"timeout_ms":500,"report_exit":true}))?;
    assert!(status.is_null() || status["success"] == true);
    assert_eq!(empty(e, "status")?["active"], false);
    assert!(empty(e, "retire").is_err());
    Ok(())
}
