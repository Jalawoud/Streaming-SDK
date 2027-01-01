use super::*;
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};
use std::{env, fs, path::Path, process::Command};

#[path = "tests_packages.rs"]
mod packages;
use packages::{seat_package, web_package};

#[test]
fn builtins_validate_without_installing_or_executing() {
    assert!(open(br#"{"helper":"untrusted"}"#, None).is_err());
    let mut endpoint = crate::open("console", b"{}", None).unwrap();
    let inventory: Value = parse(&endpoint.call("inventory", b"").unwrap()).unwrap();
    assert_eq!(inventory[0]["id"], "host.management.console");
    assert_eq!(inventory[0]["limit"], 32 << 20);
    assert_eq!(inventory[1]["id"], "host.session.seats");
    assert_eq!(inventory[1]["target"], updates::TARGET);
    for (method, bytes) in [
        ("web.validate", web_package()),
        ("seat.validate", seat_package()),
    ] {
        assert_eq!(
            endpoint
                .call(method, &bytes[..bytes.len() - 1])
                .unwrap_err()
                .code,
            1
        );
        assert_eq!(endpoint.call(method, &bytes).unwrap(), b"null");
    }
    assert_eq!(
        endpoint
            .call("seat.command", br#""start""#)
            .unwrap_err()
            .code,
        1
    );
    assert_eq!(
        endpoint
            .call("seat.execute", br#""tick""#)
            .unwrap_err()
            .code,
        1
    );
    assert_eq!(
        endpoint
            .call("seat.worker_for_helper", b"../worker")
            .unwrap_err()
            .code,
        1
    );
    let exe = env::current_exe().unwrap();
    assert_eq!(
        endpoint.call("seat.worker_for_helper", b"").unwrap(),
        json(seat::worker_for_helper(&exe).unwrap()).unwrap()
    );
    assert_eq!(endpoint.call("seat.launch", b"").unwrap_err().code, 3);
}

#[test]
fn authorization_failures_are_closed_and_recoverable() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let calls = AtomicUsize::new(0);
    let host = open(
        b"{}",
        Some(Peer::new(move |_, _| {
            match calls.fetch_add(1, Ordering::Relaxed) {
                0 => Err(Error::failed("untrusted diagnostic")),
                1 => Ok(Vec::new()),
                2 => json(false),
                _ => json(true),
            }
        })),
    )
    .unwrap();
    for expected in ["callback failed", "boolean", "did not authorize"] {
        let error = host.share("web").err().expect("unexpected update grant");
        assert_eq!(error.code, 2);
        assert!(error.message.contains(expected));
        assert!(!error.message.contains("untrusted"));
    }
    assert!(host.share("web").is_ok());
}

#[test]
fn decoder_preserves_all_fields_and_recovers_after_invalid_input() {
    let mut ep = open(b"{}", None).unwrap();
    for bad in [
        &[1, 2, 3][..],
        &[4, 5, 6, 80, 93, 51],
        &[4, 5, 6, 80, 93, 15, 0],
    ] {
        assert_eq!(ep.call("seat.pacing.decode", bad).unwrap_err().code, 1);
    }
    assert_eq!(
        ep.call("seat.pacing.decode", &[2, 3, 3, 65, 85, 25])
            .unwrap(),
        ep.call("seat.pacing.bundled", b"").unwrap()
    );
    let policy: Value = parse(
        &ep.call("seat.pacing.decode", &[4, 5, 6, 80, 93, 15])
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        policy,
        json!({
            "overload_samples":4, "contention_samples":5, "recovery_samples":6,
            "overload_floor":0.8, "contention_floor":0.93, "recovery_multiplier":1.015
        })
    );
}

fn publish(root: &Path, module: &Module<'_>, data: &[u8], key: &SigningKey) -> String {
    let digest = hex::encode(Sha256::digest(data));
    let manifest = json!({
        "id":module.id, "contract":module.contract, "target":module.target,
        "version":"1.0.1", "size":data.len(), "sha256":digest
    })
    .to_string();
    let feed = root.join(module.id);
    fs::create_dir_all(&feed).unwrap();
    fs::write(feed.join(&digest), data).unwrap();
    fs::write(
        feed.join("latest.json"),
        json!({
            "manifest":manifest, "signature":hex::encode(key.sign(manifest.as_bytes()).to_bytes())
        })
        .to_string(),
    )
    .unwrap();
    digest
}

fn host_updater(bundled: &dyn Endpoint) -> Box<dyn Endpoint> {
    assert!(bundled.share("seat").is_err());
    let peer = Peer::new(|method, bytes| {
        assert_eq!(method, "console.authorize");
        let request: Value = parse(bytes)?;
        assert_eq!(request["action"], "grant_updater");
        json(matches!(
            (request["method"].as_str(), request["module"]["id"].as_str()),
            (Some("@share.web"), Some("host.management.console"))
                | (Some("@share.seat"), Some("host.session.seats"))
        ))
    });
    let host = open(b"{}", Some(peer)).unwrap();
    let grants = [host.share("web").unwrap(), host.share("seat").unwrap()];
    drop(host);
    let mut updater = with_shared(&grants, || crate::open("updates", b"{}", None)).unwrap();
    assert_eq!(
        updater.call("inventory", b"").unwrap(),
        json([descriptor(&web::MODULE), descriptor(&seat::MODULE)]).unwrap()
    );
    assert!(
        updater
            .call("run", br#"{"app":"client","action":"status"}"#)
            .is_err()
    );
    assert!(
        updater
            .call("selected_bytes", br#""host.session.seats""#)
            .is_err()
    );
    updater
}

#[test]
fn signed_releases_remain_pinned_until_close() {
    // The seat SDK requires a machine pin beside the running executable.
    // Isolate both the executable and process environment from the real host.
    const CHILD: &str = "STREAMING_ABI_CONSOLE_TEST";
    let Some(child) = env::var_os(CHILD) else {
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join(format!("test{}", env::consts::EXE_SUFFIX));
        fs::copy(env::current_exe().unwrap(), &exe).unwrap();
        let mut command = Command::new(&exe);
        command
            .args([
                "--exact",
                "console::tests::signed_releases_remain_pinned_until_close",
            ])
            .env(CHILD, &exe)
            .env_remove("STREAMING_MODULAR_HOST")
            .env(
                "STREAMING_MODULES",
                tmp.path().join("streaming-modules.json"),
            );
        // A concurrent fork can briefly inherit the copy's writer until exec.
        // Retry just this launch error, never a failing child or another error.
        let mut retries = 10;
        let output = loop {
            match command.output() {
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && retries > 0 => {
                    retries -= 1;
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                result => break result.unwrap(),
            }
        };
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    };
    let exe = env::current_exe().unwrap();
    assert_eq!(child, exe);
    let root = exe.parent().unwrap();
    let config = root.join("streaming-modules.json");
    assert_eq!(env::var_os("STREAMING_MODULES").unwrap(), config);
    let mut failed = open(b"{}", None).unwrap();
    for method in ["web.selected", "seat.selected"] {
        let err = failed.call(method, b"").unwrap_err();
        assert!(err.message.contains("bundled"));
        assert!(!err.message.contains(root.to_str().unwrap()));
    }
    assert!(failed.call("seat.updater_module", br#""status""#).is_err());
    let key = SigningKey::from_bytes(&[6; 32]);
    let pin = |id: &str| json!({"repository":root.join(id), "key":hex::encode(key.verifying_key().to_bytes())});
    let pins = json!({"host.management.console": pin("host.management.console"), "host.session.seats": pin("host.session.seats")});
    serde_json::to_writer(fs::File::create_new(&config).unwrap(), &pins).unwrap();
    let mut bundled = open(b"{}", None).unwrap();
    assert_eq!(bundled.call("web.selected", b"").unwrap(), b"false");
    assert!(bundled.call("web.get", br#""index.html""#).is_err());
    assert!(bundled.share("assets").is_err());
    assert!(failed.share("assets").is_err());
    assert!(open(br#"{"assets":true}"#, None).is_err());
    assert_eq!(bundled.call("seat.selected", b"").unwrap(), b"null");
    assert_eq!(
        bundled.call("seat.updater_module", br#""tick""#).unwrap(),
        json(descriptor(&seat::MODULE)).unwrap()
    );

    let mut updater = host_updater(&*bundled);
    // A previously exported grant cannot outlive machine eligibility.
    let backup = root.join("paused.json");
    fs::rename(&config, &backup).unwrap();
    assert!(updater.call("inventory", b"").is_err());
    fs::rename(&backup, &config).unwrap();
    assert!(updater.call("inventory", b"").is_ok());
    publish(root, &web::MODULE, &web_package(), &key);
    updater
        .call(
            "execute",
            br#"{"id":"host.management.console","action":"update"}"#,
        )
        .unwrap();
    let seat = seat_package();
    let digest = publish(root, &seat::MODULE, &seat, &key);
    let staged = root.join(format!("{}{digest}", seat::RELEASE_PREFIX));
    let action = br#""update""#;
    assert!(bundled.call("seat.command", action).is_err());
    for reply in [b"false".as_slice(), b"{}", b""] {
        let mut denied = open(b"{}", Some(Peer::new(move |_, _| Ok(reply.to_vec())))).unwrap();
        assert!(denied.call("seat.execute", action).is_err());
    }
    assert!(!staged.exists());
    let authorize = Peer::new(|name, data| {
        assert_eq!(name, "console.authorize");
        let request: Value = parse(data)?;
        assert_eq!(request["module"]["id"], "host.session.seats");
        match (request["method"].as_str(), request["action"].as_str()) {
            (Some("seat.execute"), Some("update")) | (Some("seat.command"), Some("rollback")) => {
                json(true)
            }
            _ => json(false),
        }
    });
    let mut host = open(b"{}", Some(authorize)).unwrap();
    publish(
        root,
        &seat::MODULE,
        &seat,
        &SigningKey::from_bytes(&[5; 32]),
    );
    assert!(host.call("seat.execute", action).is_err());
    assert!(!staged.exists());
    publish(root, &seat::MODULE, &seat, &key);
    let result: Value = parse(&host.call("seat.execute", action).unwrap()).unwrap();
    assert_eq!(result["status"], "selected");
    let release: Value = parse(&host.call("seat.selected", b"").unwrap()).unwrap();
    assert_eq!(release["directory"], staged.to_str().unwrap());
    assert_eq!(release["pacing"]["overload_samples"], 4);
    assert_eq!(
        fs::read(staged.join("seat-pacing.bin")).unwrap(),
        [4, 5, 6, 80, 93, 15]
    );
    let report: Value = parse(
        &updater
            .call("run", br#"{"app":"host","action":"status"}"#)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(report["modules"][1]["selected"], "1.0.1");
    assert!(report["modules"][1]["error"].is_null());
    assert_eq!(host.call("web.selected", b"").unwrap(), b"true");
    let assets = host.share("assets").unwrap();
    let icon = br#""assets/icon.png""#;
    assert_eq!(host.call("web.get", icon).unwrap(), [0, 255, 1]);
    for missing in [br#""../index.html""#.as_slice(), br#""missing.js""#] {
        assert_eq!(host.call("web.get", missing).unwrap(), b"");
    }
    for method in ["web.selected", "seat.selected"] {
        assert!(failed.call(method, b"").is_err());
    }
    assert_eq!(bundled.call("web.selected", b"").unwrap(), b"false");
    assert_eq!(bundled.call("seat.selected", b"").unwrap(), b"null");
    updater
        .call(
            "execute",
            br#"{"id":"host.management.console","action":"rollback"}"#,
        )
        .unwrap();
    assert_eq!(
        host.call("seat.command", br#""rollback""#).unwrap(),
        b"null"
    );
    assert_eq!(host.call("web.get", icon).unwrap(), [0, 255, 1]);
    assert_eq!(
        host.call("seat.selected", b"").unwrap(),
        json(release).unwrap()
    );
    drop(host);
    // Clones keep the same immutable release after rollback and source close.
    // A recipient cannot acquire either update grant, even with a peer.
    let jobs = (0..2)
        .map(|_| {
            let grant = assets.clone();
            std::thread::spawn(move || {
                let config = br#"{"assets":true}"#;
                let mut reader = with_shared(&[grant], || {
                    assert!(open(b"{}", None).is_err());
                    let peer = Peer::new(|_, _| json(true));
                    assert!(open(config, Some(peer)).is_err());
                    open(config, None)
                })
                .unwrap();
                assert_eq!(reader.call("web.selected", b"").unwrap(), b"true");
                assert_eq!(reader.call("web.get", icon).unwrap(), [0, 255, 1]);
                for name in ["web", "seat", "assets"] {
                    assert!(reader.share(name).is_err());
                }
                for method in ["inventory", "seat.selected", "seat.execute", "web.validate"] {
                    assert_eq!(reader.call(method, b"").unwrap_err().code, 3);
                }
                assert_eq!(reader.call("web.get", br#""absent""#).unwrap(), b"");
            })
        })
        .collect::<Vec<_>>();
    drop(assets);
    for job in jobs {
        job.join().unwrap();
    }
    let mut next = open(b"{}", None).unwrap();
    assert_eq!(next.call("web.selected", b"").unwrap(), b"false");
    assert_eq!(next.call("seat.selected", b"").unwrap(), b"null");
}
