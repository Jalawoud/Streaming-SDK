//! Exercise the linked C ABI, including every excluded method and service.
mod auxiliary;
mod projection_values;

use std::sync::Arc;
use streaming_sdk::{
    Endpoint, Result,
    sys::{STREAMING_INVALID, STREAMING_UNSUPPORTED},
};

fn check_domain(
    bridge: &mut Endpoint,
    name: &str,
    contract: &str,
    methods: &[&str],
) -> Result<usize> {
    for settings in [
        r#"{"target":"seat"}"#,
        r#"{"provider":"native"}"#,
        r#"{"source":"desktop"}"#,
        r#"{"process":100}"#,
        r#"{"diagnostics":true}"#,
        "[]",
    ] {
        let error = Endpoint::open(name, settings.as_bytes()).unwrap_err();
        assert_eq!(error.code, STREAMING_INVALID as i32, "{name} {settings}");
    }
    // The general ABI can accept a peer. This specific implementation must
    // release it before open returns and cannot call it to obtain a provider.
    let held = Arc::new(());
    let registration = Arc::clone(&held);
    let mut endpoint = Endpoint::open_with(name, b"{}", move |_, _| {
        let _ = &registration;
        panic!("unexpected provider callback")
    })?;
    assert_eq!(Arc::strong_count(&held), 1, "{name} retained the peer");
    let mut expected = String::new();
    let mut excluded = 0;
    for line in contract.split_inclusive('\n') {
        let (method, _) = line.split_once('\t').unwrap();
        if method == "@open" || methods.contains(&method) {
            expected.push_str(line);
        } else {
            let error = if let Some(service) = method.strip_prefix("@share.") {
                endpoint.share(service).unwrap_err()
            } else {
                endpoint.call(method, &[]).unwrap_err()
            };
            assert_eq!(error.code, STREAMING_UNSUPPORTED as i32, "{name}.{method}");
            excluded += 1;
        }
    }
    assert_eq!(expected.lines().count(), methods.len() + 1);
    assert_eq!(
        bridge.call("catalog", name.as_bytes())?,
        expected.as_bytes()
    );
    endpoint.close()?;
    Ok(excluded)
}

fn main() -> Result<()> {
    auxiliary::activate(streaming_sdk::abi_version());
    let mut bridge = Endpoint::open("bridge", b"{}")?;
    let mut excluded = 0;
    excluded += check_domain(
        &mut bridge,
        "output",
        include_str!("../../contracts/output.tsv"),
        &[
            "desktop.event",
            "phase.ends",
            "pointer.bundled",
            "pointer.convert",
            "pointer.request",
            "sample.tilt_axes",
        ],
    )?;
    excluded += check_domain(
        &mut bridge,
        "devices",
        include_str!("../../contracts/devices.tsv"),
        &[
            "decode",
            "profile.from_family",
            "profile.from_sdl",
            "report.accepts_sensor_command",
            "report.descriptor",
            "snapshot.buttons",
            "snapshot.hat",
            "snapshot.updated",
        ],
    )?;
    excluded += check_domain(
        &mut bridge,
        "display",
        include_str!("../../contracts/display.tsv"),
        &["schema", "capture.schema"],
    )?;
    excluded += check_domain(
        &mut bridge,
        "codecs",
        include_str!("../../contracts/codecs.tsv"),
        &["av1_access_unit_is_framed", "pyrowave.supports_dmabuf_size"],
    )?;
    assert_eq!(excluded, 91);
    bridge.close()?;
    let mut result = projection_values::sample()?;
    result["excluded"] = excluded.into();
    auxiliary::send(result);
    Ok(())
}
