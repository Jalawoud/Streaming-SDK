//! Run the packaged companion against the same signed fixture as the manager.
#![cfg(not(target_os = "android"))]

#[path = "../../tests/fixtures/signed_module.rs"]
mod signed_module;

use signed_module::{ID, fixture};
use std::process::Command;
use streaming_client_plugins::Result;

#[test]
fn updater_cli_uses_the_packaged_release_and_returns_one_report() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fixture(dir.path())?;
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_streaming-client-plugin-manager"))
            .args([
                "--app-id",
                "example.viewer",
                "--app-version",
                "1.0.0",
                "--bundled-plugins",
            ])
            .arg(dir.path().join("package"))
            .args(["modules", "updater"])
            .args(args)
            .env("STREAMING_MODULES", dir.path().join("modules.json"))
            .env_remove("STREAMING_MODULAR_CLIENT")
            .output()
    };
    for args in [
        &[][..],
        &["rollback"],
        &["check", "core.vrr"],
        &["update", ID, "extra"],
    ] {
        let reply = run(args)?;
        assert!(
            !reply.status.success() && reply.stdout.is_empty(),
            "{reply:?}"
        );
    }
    for (args, selected) in [
        (&["check"][..], "1.0.0"),
        (&["update", ID], "2.0.0"),
        (&["status"], "2.0.0"),
        (&["rollback", ID], "1.0.0"),
    ] {
        let reply = run(args)?;
        assert!(reply.status.success(), "{reply:?}");
        let report: serde_json::Value = serde_json::from_slice(&reply.stdout)?;
        let entries = report["modules"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["id"], ID);
        assert_eq!(entries[0]["selected"], selected);
        assert_eq!(entries[0]["can_rollback"], selected == "2.0.0");
        if args == ["check"] {
            assert_eq!(entries[0]["available"], "2.0.0");
        }
    }
    Ok(())
}
