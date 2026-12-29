//! An example advisory worker. It sees the selected axes, never the
//! destination, requested bitrate, frame times, credentials or session.
#[cfg(any(target_os = "linux", windows))]
fn main() -> Result<(), streaming_plugin_groups::Error> {
    use serde::Deserialize;
    use serde_json::{Value, json};
    use streaming_plugin_groups::{Descriptor, InterfaceError};
    use streaming_sandbox::protocol::interfaces::worker;
    use streaming_security::EffectiveGrants;

    #[derive(Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum Axes {
        Transport,
        Pacing,
        Both,
    }

    fn propose(axes: Axes) -> Value {
        let mut result = json!({});
        if !matches!(axes, Axes::Pacing) {
            result["kbps"] = json!({"min": 500, "max": 40_000, "preferred": 23_750});
        }
        if !matches!(axes, Axes::Transport) {
            result["horizon_us"] = json!({"min": 0, "max": 25_000, "preferred": 20_000});
        }
        result
    }

    // Explicit test reference. The real launcher never supplies arguments.
    let args: Vec<_> = std::env::args().skip(1).collect();
    if let [mode, axes] = args.as_slice()
        && mode == "--reference"
    {
        println!("{}", propose(serde_json::from_value(json!(axes))?));
        return Ok(());
    }
    let grants = EffectiveGrants::from_env()?.ok_or("requires an isolated worker")?;
    if !args.is_empty() || !grants.operations().is_empty() {
        return Err("no arguments or additional grants expected".into());
    }
    let descriptor = Descriptor {
        id: "streaming.limits".into(),
        major: 1,
        minor: 0,
        client_crate: None,
        operations: vec!["propose".into()],
    };
    worker::publish(descriptor, |request, decision| {
        if request.caller != "application" || request.operation != "propose" {
            return Err(InterfaceError::Denied);
        }
        Ok(decision.fulfill(worker::encode(&propose(request.decode()?))?))
    })?;
    Ok(())
}

#[cfg(not(any(target_os = "linux", windows)))]
fn main() {
    eprintln!("This example requires a Linux or Windows worker.");
    std::process::exit(1);
}
