//! Export the complete bundled maps, inspect the active maps or manage updates.
use streaming_client_input::{CLIENT, bundled_client, vk};
use streaming_host_input::{BUNDLED_KEYS, HOST, KEYS};

fn main() -> streaming_updates::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [action, id] = args.as_slice() else {
        return Err(
            "expected export|active|status|check|update|rollback client.input.devices|host.input.devices".into(),
        );
    };
    let module = match id.as_str() {
        "client.input.devices" => &CLIENT,
        "host.input.devices" => &HOST,
        _ => return Err("unknown input module".into()),
    };
    let json = match (action.as_str(), id.as_str()) {
        ("export", "client.input.devices") => serde_json::to_string(&bundled_client())?,
        ("export", _) => serde_json::to_string(BUNDLED_KEYS)?,
        ("active", "client.input.devices") => {
            let keys: Vec<_> = (0..512).filter_map(|s| vk(s).map(|v| (s, v))).collect();
            serde_json::to_string(&keys)?
        }
        ("active", _) => serde_json::to_string(&*KEYS)?,
        _ => return streaming_updates::command(module, action),
    };
    println!("{json}");
    Ok(())
}
