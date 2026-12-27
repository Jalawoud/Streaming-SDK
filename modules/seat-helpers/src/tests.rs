use super::*;
use ed25519_dalek::{Signer, SigningKey};
use serde_json::json;
use std::process::Command;

fn payload(text: &[u8]) -> Vec<u8> {
    let mut exe = [0u8; 112];
    exe[..2].copy_from_slice(b"MZ");
    exe[60] = 64;
    exe[64..70].copy_from_slice(b"PE\0\0\x64\x86");
    exe[88..90].copy_from_slice(&[11, 2]);
    let mut addon = exe;
    addon[87] = 0x20;
    let mut bytes = b"SEAT01\n".to_vec();
    for data in [
        text,
        b"controller",
        b"child",
        b"worker",
        &exe,
        &addon,
        &[2, 3, 3, 65, 85, 25],
    ] {
        bytes.extend((data.len() as u32).to_le_bytes());
        bytes.extend(data);
    }
    bytes
}

#[test]
fn format_and_layout() {
    let data = payload(b"release");
    assert!(unpack(&data).is_ok());
    for n in 0..data.len() {
        assert!(unpack(&data[..n]).is_err());
    }
    let mut extra = data;
    extra.push(0);
    assert!(unpack(&extra).is_err());
    assert!(unpack(&payload(b"")).is_err());
    assert!(unpack(&payload(b"\0bad")).is_err());
    let root = Path::new("app");
    for d in [root.to_owned(), directory(root, &extra)] {
        assert_eq!(
            worker_for_helper(&d.join(NAMES[4])).unwrap(),
            root.join("vibeshine-core.exe")
        );
    }
}

#[test]
fn signed_selections() {
    // Isolate environment and installation root from other processes.
    if env::var_os("SEAT_TEST_CHILD").is_none() {
        let temp = tempfile::tempdir().unwrap();
        let child = temp.path().join(format!("test{}", env::consts::EXE_SUFFIX));
        fs::copy(env::current_exe().unwrap(), &child).unwrap();
        let out = Command::new(&child)
            .env("SEAT_TEST_CHILD", &child)
            .env("STREAMING_MODULES", temp.path().join(CONFIG))
            .args(["--exact", "tests::signed_selections", "--nocapture"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }
    assert_eq!(
        env::var_os("SEAT_TEST_CHILD").unwrap(),
        env::current_exe().unwrap()
    );
    run().unwrap();
}

fn run() -> Result<()> {
    let root = app_root()?;
    let key = SigningKey::from_bytes(&[7; 32]);
    let feed = root.join("repo");
    fs::create_dir(&feed)?;
    fs::write(
        root.join(CONFIG),
        json!({(MODULE.id): {
            "key": hex::encode(key.verifying_key().to_bytes()), "repository": feed, "native": true
        }})
        .to_string(),
    )?;
    assert!(trusted_config(&feed).is_err());
    let publish = |bytes: &[u8], version: &str, signer: &SigningKey| -> Result<()> {
        let digest = format!("{:x}", Sha256::digest(bytes));
        let manifest = json!({
            "id": MODULE.id, "contract": MODULE.contract, "target": MODULE.target,
            "version": version, "size": bytes.len(), "sha256": digest
        })
        .to_string();
        fs::write(feed.join(&digest), bytes)?;
        fs::write(feed.join("latest.json"), json!({
            "manifest": manifest, "signature": hex::encode(signer.sign(manifest.as_bytes()).to_bytes())
        }).to_string())?;
        Ok(())
    };
    assert!(selected()?.is_none());
    publish(&payload(b"first"), "0.1.1", &key)?;
    command("check")?;
    assert!(selected()?.is_none());
    command("update")?;
    let first = selected()?.unwrap();
    publish(
        &payload(b"invalid"),
        "0.1.2",
        &SigningKey::from_bytes(&[9; 32]),
    )?;
    assert!(command("update").is_err());
    assert_eq!(first.pacing, PacingPolicy::BUNDLED);
    let mut second = payload(b"second");
    *second.last_mut().unwrap() = 255;
    publish(&second, "0.1.2", &key)?;
    assert!(command("update").is_err());
    *second.last_mut().unwrap() = 15;
    let bad = directory(&root, &second);
    fs::create_dir(&bad)?;
    publish(&second, "0.1.2", &key)?;
    assert!(command("update").is_err());
    assert_eq!(first.directory(), selected()?.unwrap().directory());
    fs::remove_dir(&bad)?;
    let run = |action: &str, arg: Option<&str>| {
        streaming_updates::updater::run("host", &[updater_module(action)?], action, arg)
    };
    run("policy", Some("install"))?;
    let tick = run("tick", None)?;
    assert_eq!(tick["modules"][0]["changed"], true);
    assert_eq!(tick["modules"][0]["selected"], "0.1.2");
    assert_eq!(fs::read(first.directory().join(NAMES[0]))?, b"first");
    assert_eq!(
        fs::read(selected()?.unwrap().directory().join(NAMES[0]))?,
        b"second"
    );
    assert_eq!(selected()?.unwrap().pacing.recovery_multiplier, 1.015);
    assert_eq!(first.pacing, PacingPolicy::BUNDLED);
    fs::write(bad.join(NAMES[1]), b"changed")?;
    assert!(selected().is_err());
    assert!(command("status").is_err());
    command("rollback")?;
    assert_eq!(first.directory(), selected()?.unwrap().directory());
    command("rollback")?;
    assert!(selected()?.is_none());
    Ok(())
}
