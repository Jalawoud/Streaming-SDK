//! Example display contributor. Games labelled "Co-op: " come first and
//! receive shorter aliases. Hide utilities from the ordinary shelf.
#[cfg(any(target_os = "linux", windows))]
fn main() -> Result<(), streaming_plugin_groups::Error> {
    use serde::Deserialize;
    use serde_json::json;
    use streaming_plugin_groups::{Descriptor, InterfaceError};
    use streaming_sandbox::protocol::interfaces::worker;
    use streaming_security::EffectiveGrants;

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Title {
        slot: u32,
        title: String,
    }
    let grants = EffectiveGrants::from_env()?.ok_or("requires an isolated worker")?;
    if !grants.operations().is_empty() {
        return Err("no grants expected".into());
    }
    let descriptor = Descriptor {
        id: "streaming.library".into(),
        major: 1,
        minor: 0,
        client_crate: None,
        operations: vec!["project".into()],
    };
    worker::publish(descriptor, |request, decision| {
        if request.caller != "application" || request.operation != "project" {
            return Err(InterfaceError::Denied);
        }
        let rows: Vec<Title> = request.decode()?;
        let edits: Vec<_> = rows
            .iter()
            .map(|row| {
                let coop = row
                    .title
                    .strip_prefix("Co-op: ")
                    .filter(|s| !s.trim().is_empty());
                json!({
                    "slot": row.slot,
                    "title": coop.unwrap_or(&row.title),
                    "order": if coop.is_some() { -10 } else { 0 },
                    "visible": !row.title.starts_with("Tools: "),
                })
            })
            .collect();
        Ok(decision.fulfill(worker::encode(&edits)?))
    })?;
    Ok(())
}

#[cfg(not(any(target_os = "linux", windows)))]
fn main() {
    eprintln!("This example requires a Linux or Windows worker.");
    std::process::exit(1);
}
