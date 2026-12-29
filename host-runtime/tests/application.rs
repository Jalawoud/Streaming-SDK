use std::process::Command;
use streaming_host_runtime::{Application, Error};

#[test]
fn standalone_host_uses_sdk_defaults_without_a_consumer_checkout() {
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_streaming-host"))
            .env_remove("STREAMING_MODULES")
            .env_remove("STREAMING_MODULAR_HOST")
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    assert_eq!(
        run(&["--version"]).trim(),
        concat!("Streaming Host ", env!("CARGO_PKG_VERSION"))
    );
    let inventory = run(&["modules", "list"]);
    assert!(inventory.contains("host.input.devices"));
    assert!(inventory.contains("host.management.console"));
    assert!(!inventory.contains("client."));
}

#[test]
fn embedding_installs_one_valid_identity_for_the_process() -> Result<(), Error> {
    let app = Application {
        id: "studio",
        name: "Studio",
        version: "1.2.3",
        state_folder: "studio",
        previous_names: &["Old Studio"],
        ..Application::default()
    };
    let run = |host: Application| host.run_with_args(["--version".to_owned()]);
    assert!(
        run(Application {
            state_folder: "../other",
            ..app
        })
        .is_err()
    );
    assert!(run(Application { id: "api", ..app }).is_err());
    run(app)?;
    assert!(run(Application::default()).is_err());
    Ok(())
}
