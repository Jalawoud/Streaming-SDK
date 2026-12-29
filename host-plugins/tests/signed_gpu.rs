//! Exercise the actual signed provider policy, independent of the DMA-BUF,
//! capture and encoder channels. The hardware check is strictly opt-in.
#![cfg(any(target_os = "linux", windows))]
#[path = "fixtures/enrollment.rs"]
mod fixture;

use std::path::Path;
#[cfg(target_os = "linux")]
use streaming_host_plugins::permissions;
use streaming_host_plugins::{
    Database, Error, PluginSettings,
    interfaces::{Grant, SessionInterfaces, WorkerMedia},
    sdk::{interfaces::Method, privileges::Level},
};

const WORKER: &str = "signed_gpu_worker";
const CHECK: Method<u32, [u32; 4]> = Method::new("example.scratch", 1, 0, "check");

fn gpu() -> Grant {
    Grant {
        interface: "streaming.worker".into(),
        major: 1,
        operation: "gpu".into(),
    }
}

fn graph(db: &Database) -> Result<SessionInterfaces, Error> {
    fixture::graph(&PluginSettings::new(db.clone()))
}

fn without_device(root: &Path) -> Result<(), Error> {
    let db = Database::open(&root.join("deny.sqlite"))?;
    gpu().validate(Level::User)?;
    assert!(gpu().validate(Level::Root).is_err());
    let id = "fixture.scratch";
    let module = fixture::sign_worker(WORKER, id, &[], &[gpu()])?;
    let mut session = graph(&db)?;
    #[cfg(windows)]
    {
        let selected = WorkerMedia {
            gpu: Some("GPU0".into()),
            ..WorkerMedia::default()
        };
        let err = session
            .register_with_media(&module, CHECK.interface, CHECK.major, &selected)
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "Windows isolated workers do not support media device grants"
        );
        assert!(streaming_host_plugins::permissions::list(&db)?.is_empty());
        fixture::report("PASS signed GPU Windows device grant declined before approval or launch");
    }
    #[cfg(target_os = "linux")]
    let selected = WorkerMedia {
        gpu: Some("/dev/dri/renderD129".into()),
        ..WorkerMedia::default()
    };
    #[cfg(windows)]
    let selected = WorkerMedia::default();
    let register = |g: &mut SessionInterfaces| {
        g.register_with_media(&module, CHECK.interface, CHECK.major, &selected)
    };
    assert!(register(&mut session).is_err());
    let approved = fixture::approve(&db, id, &[])?;
    assert_eq!(approved.request.optional, vec![gpu()]);
    register(&mut session)?;
    let methods = [Grant::method(CHECK)];
    let caller = session.builtin("fixture", &methods)?;
    assert_eq!(CHECK.call(&caller, &3141)?, [0, 0, 0, 3141]);
    fixture::revoke(&db, approved)?;
    assert!(CHECK.call(&caller, &9).is_err());
    assert!(register(&mut graph(&db)?).is_err());
    fixture::report(
        "PASS signed GPU optional grant withheld, provider remains useful with no device, live revoke and restart refused",
    );
    Ok(())
}

#[test]
#[ignore = "requires signed_gpu.py and native OS isolation"]
fn signed_gpu_no_device() -> Result<(), Error> {
    fixture::run("gpu-withheld", without_device)
}

#[cfg(target_os = "linux")]
fn with_device(root: &Path) -> Result<(), Error> {
    let node = std::env::var("STREAMING_TEST_I915_NODE")?;
    let minor = node
        .strip_prefix("/dev/dri/renderD")
        .ok_or("select an i915 render node")?
        .parse::<u32>()?;
    assert_eq!(node, format!("/dev/dri/renderD{minor}"));
    assert!(minor >= 128);
    let sysfs = std::fs::canonicalize(format!("/sys/class/drm/renderD{minor}/device/driver"))?;
    assert_eq!(sysfs.file_name().unwrap(), "i915");
    let executable =
        Path::new(&std::env::var_os("STREAMING_TEST_HOST_WORKERS").unwrap()).join(WORKER);
    let reference = |seed: u32| -> Result<[u32; 4], Error> {
        let output = std::process::Command::new(&executable)
            .arg("--reference")
            .arg(seed.to_string())
            .output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(serde_json::from_slice(&output.stdout)?)
    };
    let db = Database::open(&root.join("allow.sqlite"))?;
    let id = "fixture.selected";
    let module = fixture::sign_worker(WORKER, id, &[gpu()], &[])?;
    let selected = WorkerMedia {
        gpu: Some(node.clone().into()),
        ..WorkerMedia::default()
    };
    let mut session = graph(&db)?;
    let register = |g: &mut SessionInterfaces| {
        g.register_with_media(&module, CHECK.interface, CHECK.major, &selected)
    };
    assert!(register(&mut session).is_err());
    let approved = fixture::approve(&db, id, &[gpu()])?;
    assert!(approved.scope.contains(&format!("GPU {node}")));
    assert_eq!(approved.approved, [gpu()]);
    register(&mut session)?;
    let methods = [Grant::method(CHECK)];
    let caller = session.builtin("fixture", &methods)?;
    assert!(CHECK.call(&session.builtin("other", &[])?, &5).is_err());
    for seed in [0x13579u32, 0x3426ab12u32] {
        let expected = reference(seed)?;
        let reply = CHECK.call(&caller, &seed)?;
        assert_eq!(expected, reply);
        assert!(reply[1] > 0);
        assert_eq!(
            [reply[0], reply[2], reply[3]],
            [minor, 4096, seed ^ 1023u32.wrapping_mul(2654435761)]
        );
        fixture::report(&format!(
            "PASS signed GPU direct and User {node} device={:#x} bytes={} pattern={:#x} last={:#x}",
            reply[1], reply[2], seed, reply[3]
        ));
    }
    let other = WorkerMedia {
        gpu: Some("/dev/dri/renderD9999".into()),
        ..WorkerMedia::default()
    };
    assert!(
        graph(&db)?
            .register_with_media(&module, CHECK.interface, CHECK.major, &other)
            .is_err()
    );
    assert!(
        permissions::list(&db)?
            .iter()
            .any(|row| row.status == permissions::Status::Pending
                && row.scope.contains("GPU /dev/dri/renderD9999"))
    );
    fixture::revoke(&db, approved)?;
    assert!(CHECK.call(&caller, &10).is_err());
    assert!(register(&mut graph(&db)?).is_err());
    fixture::report(
        "PASS signed GPU only selected render node visible, no capture, encoder or network grant, changed scope pending, revoked live method and restart refused",
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires signed_gpu.py, explicit STREAMING_TEST_I915_NODE and Bubblewrap"]
fn signed_gpu_selected_node() -> Result<(), Error> {
    fixture::run("gpu-selected", with_device)
}
