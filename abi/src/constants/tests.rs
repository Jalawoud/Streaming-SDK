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
fn local_image_limit_follows_the_client_plugin_feature_and_platform() {
    let name = "streaming_client_plugins::plugins::local::MAX_IMAGE";
    let values = query(name.as_bytes());
    assert_eq!(
        values.contains_key(name),
        cfg!(all(
            any(feature = "client-managers", feature = "client"),
            any(target_os = "linux", windows)
        ))
    );
    #[cfg(all(
        any(feature = "client-managers", feature = "client"),
        any(target_os = "linux", windows)
    ))]
    assert_eq!(values[name], streaming_client_plugins::local::MAX_IMAGE);
    let name = "streaming_client_plugins::plugins::local::MAX_DATA";
    let data = query(name.as_bytes());
    assert_eq!(
        data.contains_key(name),
        cfg!(all(
            any(feature = "client-managers", feature = "client"),
            target_os = "linux"
        ))
    );
    #[cfg(all(
        any(feature = "client-managers", feature = "client"),
        target_os = "linux"
    ))]
    assert_eq!(data[name], streaming_client_plugins::local::MAX_DATA);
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
        !cfg!(feature = "host-protocol-values")
    );
    for group in [
        "streaming_host_desktop_clipboard::",
        "streaming_host_device_output::",
        "streaming_host_display_engine::",
        "streaming_host_encode_pyrowave::",
        "streaming_host_input_devices::",
        "streaming_host_virtual_screen::",
    ] {
        assert_eq!(
            query(group.as_bytes()).is_empty(),
            !cfg!(feature = "host-values"),
            "{group}"
        );
    }
    assert_eq!(
        query(b"streaming_client_input::").is_empty(),
        !cfg!(feature = "client-modules")
    );
    let group = query(b"streaming_host_apollo::permissions::");
    assert_eq!(group.is_empty(), !cfg!(feature = "host-protocol-values"));
    #[cfg(feature = "host-protocol-values")]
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
fn catalog_helpers_need_both_the_host_api_and_protocol_metadata() {
    let enabled = cfg!(all(feature = "host-api", feature = "host-protocol-values"));
    assert_eq!(crate::contract("libraries").is_some(), enabled);
    assert_eq!(crate::open("libraries", b"{}", None).is_ok(), enabled);
    if let Some(table) = crate::contract("libraries") {
        assert_eq!(
            table.contains("steam.scan\t"),
            cfg!(feature = "host-modules")
        );
        assert_eq!(
            table.contains("remote.dispatch\t"),
            cfg!(feature = "host-modules")
        );
        assert!(table.contains("remote.descriptor\t"));
    }
}

#[test]
fn log_value_profile_contains_only_the_pure_parser() {
    let full = cfg!(feature = "host-managers");
    let linked = full || cfg!(feature = "host-log-values");
    let mut bridge = crate::open("bridge", b"{}", None).unwrap();
    let table = bridge.call("catalog", b"logs");
    assert_eq!(crate::DOMAINS.contains(&"logs"), linked);
    if !linked {
        assert_eq!(table.unwrap_err().code, 3);
        assert!(matches!(
            crate::open("logs", b"{}", None),
            Err(Error { code: 3, .. })
        ));
        return;
    }
    let mut logs = crate::open("logs", b"{}", None).unwrap();
    assert_eq!(logs.call("parse_log_level", br#""warning""#).unwrap(), b"3");
    assert_eq!(logs.call("parse_log_level", b"7").unwrap_err().code, 1);
    let source = include_str!("../../contracts/logs.tsv");
    if full {
        assert_eq!(table.unwrap(), source.as_bytes());
        assert!(crate::open("logs", br#"{"owner":"test"}"#, None).is_ok());
        return;
    }
    let mut expected = String::new();
    for row in source.split_inclusive('\n') {
        let method = row.split_once('\t').unwrap().0;
        if matches!(method, "@open" | "parse_log_level") {
            expected.push_str(row);
            continue;
        }
        let error = if let Some(name) = method.strip_prefix("@share.") {
            logs.share(name).err().unwrap()
        } else {
            logs.call(method, &[]).unwrap_err()
        };
        assert_eq!(error.code, 3, "{method}");
    }
    assert_eq!(table.unwrap(), expected.as_bytes());
    assert!(crate::open("logs", br#"{"owner":"test"}"#, None).is_err());
}

#[test]
fn client_model_is_explicit_and_never_replaces_a_full_player() {
    let full = cfg!(feature = "client");
    let linked = full || cfg!(feature = "client-values");
    let mut bridge = crate::open("bridge", b"{}", None).unwrap();
    let table = bridge.call("catalog", b"client");
    let key = "streaming_client_runtime::RUNTIME_VERSION";
    let constants = query(key.as_bytes());
    assert_eq!(crate::DOMAINS.contains(&"client"), linked);
    assert_eq!(table.is_ok(), linked);
    assert_eq!(constants.contains_key(key), linked);
    if cfg!(feature = "client-api") {
        let mut viewer = crate::open("viewer", b"{}", None).unwrap();
        let reply = viewer.call("runtime.version", &[]);
        if linked {
            assert_eq!(reply.unwrap(), json(&constants[key]).unwrap());
        } else {
            assert_eq!(reply.unwrap_err().code, 3);
        }
    }
    if !linked {
        assert!(matches!(
            crate::open("client", b"{}", None),
            Err(Error { code: 3, .. })
        ));
        return;
    }
    #[cfg(feature = "client")]
    assert_eq!(constants[key], streaming_client_runtime::RUNTIME_VERSION);
    #[cfg(feature = "client-values")]
    assert_eq!(constants[key], env!("STREAMING_CLIENT_MODEL_VERSION"));
    let snapshot =
        br#"{"snapshot":{"state":"_SERVER_BUSY","app":42,"paired_session_control":false}}"#;
    let deferred = br#"{"deferred":true}"#;
    let source = include_str!("../../contracts/client.tsv");
    if full {
        assert_eq!(table.unwrap(), source.as_bytes());
        assert!(crate::open("client", snapshot, None).is_err());
        let mut setup = crate::open("client", deferred, None).unwrap();
        assert!(setup.call("version", &[]).is_err());
        return;
    }
    assert!(crate::open("client", deferred, None).is_err());
    let mut model = crate::open("client", snapshot, None).unwrap();
    let mut expected = String::new();
    for row in source.split_inclusive('\n') {
        let method = row.split_once('\t').unwrap().0;
        if matches!(
            method,
            "@open" | "version" | "mode" | "presentation" | "session_action"
        ) {
            expected.push_str(row);
            continue;
        }
        let error = if let Some(name) = method.strip_prefix("@share.") {
            model.share(name).err().unwrap()
        } else {
            model.call(method, &[]).unwrap_err()
        };
        assert_eq!(error.code, 3, "{method}");
    }
    assert_eq!(table.unwrap(), expected.as_bytes());
    assert_eq!(
        model.call("version", &[]).unwrap(),
        json(&constants[key]).unwrap()
    );
    let action = model.call("session_action", b"[42,true]").unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&action).unwrap(),
        serde_json::json!({"action":"Resume","resume":true})
    );
    assert!(model.call("session_action", b"[42,false]").is_err());
}

#[test]
fn conversion_profiles_match_their_catalog_and_reject_native_calls() {
    let enabled = cfg!(all(feature = "host-api", feature = "host-values"));
    let full = cfg!(feature = "host-modules");
    let mut bridge = crate::open("bridge", b"{}", None).unwrap();
    macro_rules! contracts {
        ($($name:literal),+) => {
            [$((
                $name,
                include_str!(concat!("../../contracts/", $name, ".tsv")),
                include_str!(concat!("../../contracts/roles/", $name, ".tsv")),
            )),+]
        }
    }
    for (domain, contract, roles) in contracts!("output", "devices", "display", "codecs") {
        let table = bridge.call("catalog", domain.as_bytes());
        assert_eq!(crate::DOMAINS.contains(&domain), enabled, "{domain}");
        if !enabled {
            assert_eq!(table.unwrap_err().code, 3, "{domain}");
            assert!(matches!(
                crate::open(domain, b"{}", None),
                Err(Error { code: 3, .. })
            ));
            continue;
        }
        let mut endpoint = crate::open(domain, b"{}", None).unwrap();
        if full {
            assert_eq!(table.unwrap(), contract.as_bytes(), "{domain}");
            continue;
        }
        let mut expected = String::new();
        assert_eq!(contract.lines().count(), roles.lines().count());
        for (row, permission) in contract.split_inclusive('\n').zip(roles.lines()) {
            let (name, role) = permission.split_once('\t').unwrap();
            assert_eq!(row.split_once('\t').unwrap().0, name);
            if role == "shared" {
                expected.push_str(row);
                continue;
            }
            assert_eq!(role, "host-modules");
            let error = if let Some(capability) = name.strip_prefix("@share.") {
                endpoint.share(capability).err().unwrap()
            } else {
                endpoint.call(name, b"").unwrap_err()
            };
            assert_eq!(error.code, 3, "{domain}.{name}");
        }
        assert_eq!(table.unwrap(), expected.as_bytes(), "{domain}");
        assert!(crate::open(domain, br#"{"target":"seat"}"#, None).is_err());
    }
}

#[test]
#[cfg(all(feature = "host-protocol-values", not(feature = "host-modules")))]
fn metadata_never_registers_provider_only_domains_or_update_grants() {
    for domain in [
        "sound",
        "clipboard",
        #[cfg(not(feature = "host-api"))]
        "libraries",
        "hdr",
        "scheduling",
    ] {
        assert!(crate::contract(domain).is_none(), "{domain}");
        assert!(crate::open(domain, b"{}", None).is_err(), "{domain}");
    }
    let maps = crate::open("keymap", b"{}", None).unwrap();
    assert!(maps.share("host_input").is_err());
    assert_eq!(
        query(b"streaming_host_input::host::KEYS")["streaming_host_input::host::KEYS"],
        serde_json::json!(streaming_host_input::BUNDLED_KEYS)
    );
    #[cfg(not(feature = "streaming-host-encode"))]
    assert!(crate::open("encoder", br#"{"provider":"ffmpeg"}"#, None).is_err());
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
