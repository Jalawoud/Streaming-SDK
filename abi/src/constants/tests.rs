use super::*;

fn query(prefix: &[u8]) -> BTreeMap<String, Value> {
    serde_json::from_slice(&read(prefix).unwrap()).unwrap()
}

#[test]
fn bridge_reads_protocol_identifiers_and_public_values() {
    let mut bridge = crate::open("bridge", b"{}", None).unwrap();
    let values = query(b"");
    assert_eq!(
        bridge.call("constants", &[]).unwrap(),
        json(&values).unwrap()
    );
    #[cfg(feature = "host-api")]
    {
        assert_eq!(
            values["streaming_host_sdk::state::MAX_BATCH_ITEMS"],
            host::state::MAX_BATCH_ITEMS
        );
        assert_eq!(
            values["streaming_host_sdk::client::PAGE"]["operation"],
            host::client::PAGE.method.operation
        );
        assert_eq!(
            values["streaming_host_sdk::client::routes::SEGMENT"]["operation"],
            host::client::SEGMENT.operation
        );
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        assert_eq!(
            values["streaming_host_sdk::stream::dmabuf::GammaLut::MAX_WIRE_BYTES"],
            host::stream::dmabuf::GammaLut::MAX_WIRE_BYTES
        );
        assert_eq!(
            values["streaming_host_sdk::client::hooks::BEFORE_AUTH"],
            host::client::hooks::BEFORE_AUTH.name()
        );
        assert_eq!(
            values["streaming_portable::ffi::VS_APP_RETIRING"],
            portable_sdk::ffi::VS_APP_RETIRING
        );
    }
    assert_eq!(
        values["streaming_compat::controller::HapticsPcm::PACKET"],
        streaming_compat::controller::HapticsPcm::PACKET
    );
    #[cfg(feature = "host-api")]
    {
        assert_eq!(
            values["streaming_security::callbacks::Callback::SESSION"],
            serde_json::json!(["session.prepare", "session.event"])
        );
        assert_eq!(
            values["streaming_host_sdk::privileges::EFFECTIVE_GRANTS_ENV"],
            host::privileges::EFFECTIVE_GRANTS_ENV
        );
    }
    for (_, name) in values.iter().filter(|(key, _)| key.ends_with("_ENV")) {
        assert!(name.as_str().is_some_and(|s| s.starts_with("STREAMING_")));
    }
    assert!(!values.contains_key("streaming_host_input::managed::KEYS"));
}

#[test]
fn constant_prefix_must_be_plain_utf8() {
    #[cfg(feature = "host-api")]
    {
        let prefix = "streaming_host_sdk::client::access::operations::";
        let group = query(prefix.as_bytes());
        assert!(!group.is_empty());
        assert!(group.keys().all(|key| key.starts_with(prefix)));
        assert_eq!(
            group[&format!("{prefix}VIEW")],
            host::client::operations::VIEW
        );
    }
    assert_eq!(query(b"streaming_updates::TARGET").len(), 1);
    assert!(query(b"unavailable::feature").is_empty());
    for bad in [b"abc\0def".as_slice(), b"*.VIEW", b"\xff"] {
        assert_eq!(read(bad).unwrap_err().code, 1);
    }
}

#[test]
fn feature_gates_and_module_metadata_are_faithful() {
    assert_eq!(
        query(b"streaming_host_sdk::").is_empty(),
        !cfg!(feature = "host-api")
    );
    assert_eq!(
        query(b"streaming_client_sdk::").is_empty(),
        !cfg!(feature = "client-api")
    );
    assert_eq!(
        query(b"streaming_host_input::").is_empty(),
        !cfg!(feature = "host-modules")
    );
    assert_eq!(
        query(b"streaming_client_input::").is_empty(),
        !cfg!(feature = "client-modules")
    );
    let group = query(b"streaming_host_apollo::permissions::");
    assert_eq!(group.is_empty(), !cfg!(feature = "host-modules"));
    #[cfg(feature = "host-modules")]
    {
        assert_eq!(
            group["streaming_host_apollo::permissions::VIEW"],
            streaming_host_apollo::VIEW
        );
    }
    let web = query(b"streaming_host_web_console::MODULE");
    assert_eq!(web.is_empty(), !cfg!(feature = "host-console"));
    #[cfg(feature = "host-console")]
    {
        assert_eq!(
            web["streaming_host_web_console::MODULE"]["id"],
            streaming_host_web_console::MODULE.id
        );
        let modules = query(b"streaming_host_seat_helpers::MODULE");
        let module = &modules["streaming_host_seat_helpers::MODULE"];
        assert_eq!(module["id"], streaming_host_seat_helpers::MODULE.id);
        assert!(module.get("validate").is_none());
    }
    let viewer = query(b"streaming_client_plugins::plugins::FaceMap::SWAP");
    assert_eq!(
        viewer.is_empty(),
        !cfg!(any(feature = "client-managers", feature = "client"))
    );
    #[cfg(any(feature = "client-managers", feature = "client"))]
    assert_eq!(
        viewer["streaming_client_plugins::plugins::FaceMap::SWAP"],
        serde_json::json!([1, 0, 3, 2])
    );
}

#[test]
#[cfg(all(
    target_os = "linux",
    feature = "host-managers",
    feature = "client-managers",
    feature = "host-modules",
    feature = "client-modules",
    feature = "client"
))]
fn full_linux_build_exposes_the_constant_inventory() {
    use std::collections::BTreeSet;
    let mut expected = include_str!("../../parity/constants/public.tsv")
        .lines()
        .filter_map(|line| {
            let [_, symbol, _, route, _]: [&str; 5] =
                line.split('\t').collect::<Vec<_>>().try_into().unwrap();
            (route == "bridge.constants").then_some(symbol)
        })
        .collect::<BTreeSet<_>>();
    if streaming_host_encode::update_module().is_none() {
        expected.remove("streaming_host_encode::MODULE");
    }
    let values = query(b"");
    assert_eq!(
        values.keys().map(String::as_str).collect::<BTreeSet<_>>(),
        expected
    );
}
