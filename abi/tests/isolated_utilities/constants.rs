//! Exercise the build's own public constants without access to host configuration.
use super::{Endpoint, Result, Value, json, parse, read, write};

mod authority;
mod media;
mod session;
mod state;
mod stream;
mod validation;

pub(super) fn run() -> Result<()> {
    assert_eq!(read(), json!({"check": "constants"}));
    let mut bridge = Endpoint::open("bridge", b"{}")?;
    let values = parse(&bridge.call("constants", b"")?);
    let selected = parse(&bridge.call("constants", b"streaming_compat::video::")?);
    let mut expected = values.clone();
    expected
        .as_object_mut()
        .unwrap()
        .retain(|key, _| key.starts_with("streaming_compat::video::"));
    assert_ne!(expected, json!({}));
    assert_eq!(selected, expected);
    assert_eq!(
        parse(&bridge.call("constants", b"no_such_crate::")?),
        json!({})
    );
    assert!(bridge.call("constants", b"../").is_err());
    let domains: Value = parse(&bridge.call("domains", b"")?);
    assert!(domains.as_array().unwrap().contains(&json!("bridge")));
    let echo = b"first\0last";
    assert_eq!(bridge.call("echo", echo)?, echo);
    assert_eq!(
        bridge.call("catalog", b"bridge")?,
        include_bytes!("../../contracts/bridge.tsv")
    );
    assert!(bridge.call("catalog", b"unknown_domain").is_err());
    assert!(bridge.call("set", echo)?.is_empty());
    assert_eq!(bridge.call("get", b"")?, echo);
    let mut other = Endpoint::open("bridge", b"{}")?;
    assert!(other.call("get", b"")?.is_empty());
    let local = json!({
        "interfaces": authority::interfaces(),
        "diagnostics": authority::diagnostics()?,
        "session": session::sample()?,
        "transforms": session::transforms(),
        "state": state::sample(),
        "media": media::sample(),
        "stream": stream::sample(),
        "validation": validation::check()?,
    });
    write(
        json!({"constants": values, "domains": domains, "vectors": vectors()?,
        "private_store": true, "local": local}),
    );
    Ok(())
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

// Only the test's immutable local vectors are dispatched. The owner cannot
// provide endpoints, configuration, filenames, callbacks, or commands here.
fn vectors() -> Result<Vec<usize>> {
    let mut passed = Vec::new();
    for (index, line) in include_str!("../vectors.tsv").lines().enumerate() {
        let fields: Vec<_> = line.split('\t').collect();
        let [domain, config, method, request, expected] = fields.as_slice() else {
            panic!("invalid vector at line {}", index + 1);
        };
        if !matches!(
            *domain,
            "bridge"
                | "application"
                | "capture"
                | "diagnostics"
                | "encoder"
                | "interfaces"
                | "network"
                | "portable"
                | "protocol"
                | "reporting"
                | "session"
                | "state"
                | "transport"
        ) {
            continue;
        }
        if cfg!(windows) && (*domain, *method) == ("encoder", "drm_pq") {
            continue;
        }
        if cfg!(windows)
            && *domain == "capture"
            && (method.starts_with("gamma.") || *method == "processor.validate")
        {
            continue;
        }
        let mut endpoint = Endpoint::open(domain, config.as_bytes())?;
        let output = endpoint
            .call(method, &payload(request))
            .unwrap_or_else(|error| {
                panic!("vector {} ({domain}.{method}) failed: {error:?}", index + 1)
            });
        assert_eq!(output, payload(expected), "vector line {}", index + 1);
        passed.push(index + 1);
    }
    Ok(passed)
}
