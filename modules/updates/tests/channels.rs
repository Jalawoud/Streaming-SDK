//! One process per immutable channel registration. No network or user state.
use serde_json::json;
use streaming_updates::{Module, Result, updater};

#[test]
fn distribution_defaults_never_override_saved_policy() -> Result<()> {
    let Some(case) = std::env::var_os("TEST_CHANNEL_DEFAULT") else {
        for case in ["omitted", "install", "check"] {
            let status = std::process::Command::new(std::env::current_exe()?)
                .env_remove("STREAMING_MODULES")
                .env_remove("STREAMING_MODULAR_CLIENT")
                .env("TEST_CHANNEL_DEFAULT", case)
                .status()?;
            assert!(status.success(), "{case}");
        }
        return Ok(());
    };
    let tmp = tempfile::tempdir()?;
    let file = tmp.path().join("profile.json");
    let mut pins = json!({"repository":"Example/Modules",
        "keys":{"stable":"ab".repeat(32),"pre-release":"cd".repeat(32)},
        "modules":[{"id":"sample","contract":"sample/1","targets":["any"]}]});
    let mut bad = pins.clone();
    bad["default_mode"] = json!("typo");
    assert!(updater::register_channels(&bad.to_string(), file.clone()).is_err());
    if case != "omitted" {
        pins["default_mode"] = json!(if case == "check" { "check" } else { "install" });
    }
    updater::register_channels(&pins.to_string(), file.clone())?;
    let modules = [Module {
        id: "sample",
        contract: "sample/1",
        target: "any",
        bundled: "1.0.0",
        limit: 128,
        validate: |_| Ok(()),
    }];
    let run = |action, arg| updater::run("client", &modules, action, arg);
    let first = run("status", None)?;
    assert_eq!(first["channel"], "stable");
    assert_eq!(
        first["mode"],
        if case == "omitted" {
            "off"
        } else if case == "check" {
            "check"
        } else {
            "install"
        }
    );
    assert!(first["modules"][0]["published"].is_null());
    assert!(!file.with_extension("installed").exists());
    let preview = run("channel", Some("pre-release"))?;
    assert_eq!(preview["mode"], first["mode"]);
    assert_eq!(preview["next_check"].is_number(), first["mode"] != "off");
    run("policy", Some("off"))?;
    assert_eq!(run("tick", None)?["mode"], "off");
    assert_eq!(run("channel", Some("stable"))?["mode"], "off");
    let schedule = file
        .with_extension("installed")
        .join("channels/schedule.json");
    std::fs::write(schedule, b"{}")?;
    assert!(run("tick", None).is_err());
    Ok(())
}
