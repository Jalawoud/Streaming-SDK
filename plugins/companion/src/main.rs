//! Optional desktop companion. The app supplies its identity and directories
//! on every call. Only explicit preflight commands load native providers.
extern crate streaming_abi as _;

use serde_json::{Value, json};
use streaming_sdk::{Endpoint, catalog};

const USAGE: &str = "Usage: streaming-client-plugin-manager --app-id ID --app-version VERSION
    [--private-data ABSOLUTE-DIRECTORY] [--bundled-plugins ABSOLUTE-DIRECTORY]
    plugins manage COMMAND [ARGS] | plugins list | plugins verify DIR TRUSTED-PUBLIC.pem
    | modules list | modules ACTION ID
    | modules updater status|tick|check|update|rollback|policy [ID_OR_MODE]
    | modules updater channel stable|pre-release|canary
    | plugins check-media | plugins check-pacing [--require-timing-proposals]";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let raw = std::env::args().skip(1).collect::<Vec<_>>();
    let args = raw.iter().map(String::as_str).collect::<Vec<_>>();
    let mut args = args.as_slice();
    if matches!(args, [] | ["--help" | "-h"]) {
        println!("{USAGE}");
        return Ok(());
    }
    let (mut id, mut version) = (None, None);
    let (mut private_data, mut bundled_plugins) = (None, None);
    while let [flag, value, tail @ ..] = args {
        match *flag {
            "--app-id" if id.is_none() => id = Some(*value),
            "--app-version" if version.is_none() => version = Some(*value),
            "--private-data" if private_data.is_none() => private_data = Some(*value),
            "--bundled-plugins" if bundled_plugins.is_none() => bundled_plugins = Some(*value),
            "plugins" | "modules" => break,
            _ => return Err(USAGE.into()),
        }
        args = tail;
    }
    let (id, version) = (id.ok_or(USAGE)?, version.ok_or(USAGE)?);
    let config = serde_json::to_vec(&json!({
        "kind": "client", "id": id, "version": version,
        "private_data": private_data, "bundled_plugins": bundled_plugins,
    }))?;
    let (mut manager, method) = match args {
        ["plugins", "check-media" | "check-pacing"]
        | ["plugins", "check-pacing", "--require-timing-proposals"] => {
            // Only the explicitly requested check can authorize native loading.
            // The SDK validates the directory and sends its canonical path.
            let package = bundled_plugins.map(std::fs::canonicalize).transpose()?;
            let expected = json!({
                "id": id, "version": version, "bundled_plugins": package, "args": args,
            });
            let manager =
                Endpoint::open_with(catalog::DOMAIN_MANAGERS, &config, move |op, data| {
                    let approved = op == "managers.authorize_preflight"
                        && serde_json::from_slice::<Value>(data)
                            .is_ok_and(|value| value == expected);
                    Ok(approved.to_string().into_bytes())
                })?;
            (manager, catalog::METHOD_MANAGERS_RUN_PREFLIGHT)
        }
        _ => (
            Endpoint::open(catalog::DOMAIN_MANAGERS, &config)?,
            catalog::METHOD_MANAGERS_RUN_COMMAND,
        ),
    };
    let handled: bool = manager.call_json(method, &args)?;
    manager.close()?;
    if !handled {
        return Err(USAGE.into());
    }
    Ok(())
}
