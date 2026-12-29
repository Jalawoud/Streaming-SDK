//! Embedded SDK utilities. Accepts a role byte, never paths or service handles.
use serde_json::{Value, from_slice, json};
use std::io::{self, Read, Write};
use streaming_abi as _;
use streaming_host_sdk::privileges::{EffectiveGrants, Level};
use streaming_sdk::{Endpoint, Result};

mod catalog;
mod host_resolver;
mod host_values;
mod inputs;
mod native;
mod protocol;
mod records;
mod repository;

fn bytes(value: Value) -> Vec<u8> {
    serde_json::to_vec(&value).unwrap()
}

fn parse(data: &[u8]) -> Value {
    from_slice(data).unwrap()
}

fn call(endpoint: &mut Endpoint, method: &str, input: Value) -> Result<Value> {
    endpoint
        .call(method, &bytes(input))
        .map(|reply| parse(&reply))
}

fn write(value: Value) {
    let body = bytes(value);
    assert!(body.len() <= 60 * 1024);
    let mut out = io::stdout().lock();
    out.write_all(&(body.len() as u32).to_be_bytes()).unwrap();
    out.write_all(&body).unwrap();
    out.flush().unwrap();
}

fn payload(field: &str) -> Vec<u8> {
    if let Some(hex) = field.strip_prefix("@hex:") {
        assert_eq!(hex.len() % 2, 0);
        (0..hex.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).unwrap())
            .collect()
    } else if field == "@empty" {
        Vec::new()
    } else {
        field.as_bytes().to_vec()
    }
}

// Use the published conformance vectors unchanged. There is no dynamic dispatch
// from the caller into any of these local SDK services.
fn vectors() -> Result<Vec<usize>> {
    let mut passed = Vec::new();
    for (index, line) in include_str!("../vectors.tsv").lines().enumerate() {
        let fields: Vec<_> = line.split('\t').collect();
        let [domain, config, method, request, expected] = fields.as_slice() else {
            panic!("invalid vector at {}", index + 1)
        };
        if !matches!(
            *domain,
            "viewer" | "keymap" | "repository" | "native" | "transport" | "negotiation" | "players"
        ) {
            continue;
        }
        let request = payload(request);
        let expected = payload(expected);
        let mut api = Endpoint::open(domain, config.as_bytes())?;
        let actual = api
            .call(method, &request)
            .unwrap_or_else(|e| panic!("vector {} {domain}.{method}: {e:?}", index + 1));
        assert_eq!(actual, expected, "vector {}", index + 1);
        if *domain == "viewer" && method.starts_with("plugins.") {
            host_resolver::check(method, &request, &parse(&expected));
        }
        passed.push(index + 1);
    }
    Ok(passed)
}

fn constants() -> Result<Value> {
    let mut bridge = Endpoint::open("bridge", b"{}")?;
    let mut values = parse(&bridge.call("constants", b"")?);
    let prefixes = [
        "streaming_client_",
        "streaming_redirection::client::",
        "streaming_usbip::",
        "streaming_host_plugins::",
        "streaming_host_web_console::",
        "streaming_host_seat_helpers::",
        "streaming_host_apollo::",
        "streaming_host_desktop_clipboard::",
        "streaming_host_device_output::",
        "streaming_host_display_engine::",
        "streaming_host_encode_pyrowave::",
        "streaming_host_input::",
        "streaming_host_input_devices::",
        "streaming_host_remote_sessions::",
        "streaming_host_virtual_screen::",
        "streaming_host_encode::",
    ];
    values
        .as_object_mut()
        .unwrap()
        .retain(|key, _| prefixes.iter().any(|prefix| key.starts_with(prefix)));
    for prefix in prefixes {
        let mut expected = values.clone();
        expected
            .as_object_mut()
            .unwrap()
            .retain(|key, _| key.starts_with(prefix));
        // The independent owner checks the exact profile inventory.
        // Prefixes outside this build must resolve to an empty map.
        assert_eq!(
            parse(&bridge.call("constants", prefix.as_bytes())?),
            expected
        );
    }
    let slots = streaming_client_plugins::Slot::MEDIA
        .iter()
        .map(|slot| slot.interface())
        .collect::<Vec<_>>();
    assert_eq!(
        values["streaming_client_plugins::plugins::packaged::Slot::MEDIA"],
        json!(slots)
    );
    Ok(values)
}

fn messages() -> Result<Value> {
    // A transport *declaration* only. No receiver, clipboard or socket.
    let messages = json!([{"id":21776,"max":72,"send":true,"reliable":false}]);
    let channels = json!([{"offer":"x-test","value":1,"flags":64,"messages":messages}]);
    let config =
        json!({"declaration":{"extensions":{"transport":{"poll_us":125,"channels":channels}}}});
    let mut negotiation = Endpoint::open("negotiation", &bytes(config))?;
    let plan = call(&mut negotiation, "negotiate", json!({"sdp":"a=x-test:1"}))?;
    assert_eq!(plan["messages"][0]["key"], 21776);
    assert_eq!(
        call(&mut negotiation, "message.belongs", json!([21776, 1]))?,
        true
    );
    assert_eq!(
        call(&mut negotiation, "message.accepts", json!([21776, 72]))?,
        true
    );
    assert_eq!(
        call(&mut negotiation, "message.accepts", json!([21776, 73]))?,
        false
    );
    assert!(call(&mut negotiation, "negotiate", json!({})).is_err());
    assert!(call(&mut negotiation, "message.accepts", json!([21776, 72])).is_err());
    let mut player = Endpoint::open("players", b"{}")?;
    assert_eq!(
        parse(&player.call("redirection.allows_paste", "text ✓".as_bytes())?),
        true
    );
    assert_eq!(
        parse(&player.call("redirection.allows_paste", b"before\0after")?),
        false
    );
    assert!(player.call("redirection.allows_paste", b"\xff").is_err());
    Ok(plan["messages"].clone())
}

fn main() -> Result<()> {
    assert_eq!(streaming_sdk::abi_version(), 1);
    let mut role = [0];
    io::stdin().read_exact(&mut role).unwrap();
    assert!(matches!(role, [b'C'] | [b'P'] | [b'H']));
    write(json!({"role":role[0],"abi":1}));
    let grants = EffectiveGrants::from_env().unwrap();
    if let Some(grants) = &grants {
        assert_eq!(grants.level(), Level::User);
        assert_eq!(grants.revision(), 1);
        assert!(grants.operations().is_empty());
    }
    assert!(std::env::var_os("STREAMING_MODULES").is_none());
    if role != [b'C'] {
        // Wait for application activation confirmation before a short test.
        let mut start = [0];
        io::stdin().read_exact(&mut start).unwrap();
        assert_eq!(start, [1]);
        if role == [b'P'] {
            write(protocol::run());
        } else {
            write(host_values::run()?);
        }
        return Ok(());
    }
    assert!(streaming_client_input::policy::prepare_bundled());
    let values = constants()?;
    let local = values
        .get("streaming_host_device_output::POINTER")
        .is_some();
    for (domain, native) in [
        ("output", "desktop.send"),
        ("devices", "provider.open"),
        ("display", "capture.open"),
        ("codecs", "pyrowave.installed_library"),
    ] {
        let endpoint = Endpoint::open(domain, b"{}");
        let error = if local {
            endpoint?.call(native, &[]).unwrap_err()
        } else {
            endpoint.unwrap_err()
        };
        assert_eq!(error.code, streaming_sdk::sys::STREAMING_UNSUPPORTED as i32);
    }
    for forbidden in ["scheduling", "hdr", "clipboard", "sound"] {
        assert!(Endpoint::open(forbidden, b"{}").is_err());
    }
    assert!(Endpoint::open("encoder", br#"{"provider":"ffmpeg"}"#).is_err());
    let result = json!({
        "constants": values,
        "catalog": catalog::run()?,
        "vectors": vectors()?,
        "messages": messages()?,
        "inputs": inputs::run()?,
        "repository": repository::run(grants.is_some())?,
        "native": native::run()?,
        "records": records::run()?,
    });
    write(result);
    Ok(())
}
