use super::*;
use std::{
    fs,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

fn request(endpoint: &mut dyn Endpoint, method: &str, payload: Value) -> Value {
    parse(&endpoint.call(method, &json(payload).unwrap()).unwrap()).unwrap()
}

fn read(endpoint: &mut dyn Endpoint, method: &str) -> Value {
    parse(&endpoint.call(method, b"").unwrap()).unwrap()
}

#[test]
fn remote_identities_and_reconnect_follow_the_manifest() {
    let mut owner = crate::open("libraries", b"{}", None).unwrap();
    let api = owner.as_mut();
    assert_eq!(
        read(api, "remote.legacy_session_uuids")
            .as_array()
            .unwrap()
            .len(),
        7
    );
    assert_eq!(
        request(api, "remote.reserved_title", value!("   REMOTE Monitor")),
        true
    );
    let hidden = request(
        api,
        "remote.control",
        value!({"by":{"id":2147483606u32},"hidden":["input"]}),
    );
    assert_eq!(hidden["action"], "input");
    assert_eq!(hidden["entry"]["id"], 2147483506u32);
    assert_eq!(hidden["system_key"], "input");
    assert_eq!(hidden["available"], false);
    let uuid = hidden["entry"]["uuid"].as_str().unwrap().to_uppercase();
    for by in [value!({"uuid":uuid}), value!({"action":"input"})] {
        let reconnect = request(
            api,
            "remote.control",
            value!({"by":by,"hidden":["input"],"reconnect":true}),
        );
        assert_eq!(reconnect["entry"], hidden["entry"]);
        assert_eq!(reconnect["available"], true);
    }
    assert_eq!(
        request(api, "remote.control", value!({"by":{"id":42}})),
        Value::Null
    );
    assert!(
        api.call("remote.control", br#"{"by":{"id":42,"action":"input"}}"#)
            .is_err()
    );
}

#[test]
fn catalog_keeps_owner_and_alias_rules() {
    let mut owner = open(br#"{"protocol_caller":"builtin:moonlight"}"#, None).unwrap();
    let api = owner.as_mut();
    let mut facts = value!({"game":true,"view":true,"launch":true,"terminate":true,"running":{"id":42,"uuid":"game","name":"Example"}});
    let raw = request(api, "remote.catalog", value!({"facts":facts}));
    let menu = request(
        api,
        "remote.dispatch",
        value!({"operation":"menu","payload":facts}),
    );
    assert_eq!(menu["result"]["Ok"], raw);
    let id = 42u32 ^ 0x4000_0000;
    assert_eq!(raw["entries"][0]["id"], id);
    let shifted = request(
        api,
        "remote.catalog",
        value!({"facts":facts,"occupied":[id, id+1]}),
    );
    assert_eq!(shifted["entries"][0]["id"], id + 2);
    assert_eq!(shifted["leading"], 3);
    assert_eq!(
        request(
            api,
            "remote.leading_controls",
            value!({"facts":facts,"entries":shifted["entries"]})
        ),
        3
    );
    facts["owner"] = value!(true);
    let owned = request(api, "remote.catalog", value!({"facts":facts}));
    assert_eq!(owned["leading"], 0);
    assert_eq!(owned["entries"].as_array().unwrap().len(), 2);
    facts["view"] = value!(false);
    assert_eq!(
        request(api, "remote.catalog", value!({"facts":facts}))["entries"],
        value!([])
    );
}

#[test]
fn apollo_dialect_detection_mode_rates_and_access_are_independent() {
    let mut owner = open(b"{}", None).unwrap();
    let api = owner.as_mut();
    assert_eq!(read(api, "apollo.schema"), value!(apollo::schema()));
    assert_eq!(
        request(api, "apollo.is_uuid", value!(apollo::VIRTUAL_UUID)),
        true
    );
    assert_eq!(
        request(api, "apollo.special", value!(apollo::VIRTUAL)),
        true
    );
    assert_eq!(
        request(api, "apollo.special", value!(apollo::DESKTOP)),
        false
    );
    assert_eq!(
        api.call("apollo.tile_png", b"1").unwrap(),
        apollo::tile_png(1).unwrap()
    );
    assert!(api.call("apollo.tile_png", b"42").unwrap().is_empty());
    let mode = value!("1920x1080x59.94");
    assert_eq!(
        request(
            api,
            "apollo.detect",
            value!({"path":"/launch","fields":{"mode":mode}})
        ),
        "exclusive"
    );
    assert_eq!(
        request(
            api,
            "apollo.detect",
            value!({"path":"/launch","fields":{"mode":"1920x1080x60"}})
        ),
        "ordinary"
    );
    assert_eq!(
        request(api, "apollo.parse_mode", mode)["refresh_millihz"],
        59940
    );
    assert_eq!(
        request(api, "apollo.parse_mode", value!("0x1080x60")),
        Value::Null
    );
    let rules = request(
        api,
        "apollo.rules",
        value!({"launch_millihz":59940,"active":true,"limit_framerate":true}),
    );
    assert_eq!(rules[0]["encoding"], value!({"fixed":59940}));
    assert!(
        rules
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["budget_multiplier"] == 4)
    );
    assert_eq!(
        request(
            api,
            "apollo.grants",
            value!({"grants":apollo::LIST,"mask":apollo::LAUNCH})
        ),
        value!({"catalog":true,"view":false,"allows":false})
    );
    assert_eq!(
        request(
            api,
            "apollo.grants",
            value!({"grants":apollo::LAUNCH,"mask":apollo::LIST|apollo::LAUNCH})
        ),
        value!({"catalog":true,"view":true,"allows":true})
    );
}

#[test]
fn worker_callers_are_host_bound_and_failures_can_recover() {
    let describe = value!({"operation":"describe","payload":null});
    let mut no_caller = open(b"{}", None).unwrap();
    assert!(
        no_caller
            .call("remote.dispatch", &json(&describe).unwrap())
            .is_err()
    );
    let mut denied = open(br#"{"protocol_caller":"other"}"#, None).unwrap();
    for method in ["remote.dispatch", "apollo.dispatch"] {
        let error = request(denied.as_mut(), method, describe.clone());
        assert_eq!(error["result"]["Err"], "ProviderFailed");
        assert_eq!(error["decision"]["disposition"]["Changed"], "FailOperation");
        assert!(
            denied
                .call(
                    method,
                    br#"{"caller":"builtin:moonlight","operation":"describe","payload":null}"#
                )
                .is_err()
        );
    }
    let mut owner = open(br#"{"protocol_caller":"builtin:moonlight"}"#, None).unwrap();
    let api = owner.as_mut();
    for method in ["remote.descriptor", "apollo.descriptor"] {
        assert_eq!(read(api, method)["id"], client::INTERFACE);
    }
    let page = client::Page {
        offset: usize::MAX,
        total: usize::MAX,
        entries: vec![Entry::default()],
        ..Default::default()
    };
    assert!(
        api.call(
            "apollo.dispatch",
            &json(value!({"operation":"page","payload":page})).unwrap()
        )
        .is_err()
    );
    let invalid = request(
        api,
        "apollo.dispatch",
        value!({"operation":"validate","payload":{"fallback_mode":"bad"}}),
    );
    assert_eq!(invalid["result"]["Ok"], false);
    assert_eq!(invalid["decision"]["disposition"]["Changed"], "Degrade");
    let valid = request(
        api,
        "apollo.dispatch",
        value!({"operation":"validate","payload":{"fallback_mode":"1280x720x60"}}),
    );
    assert_eq!(valid["result"]["Ok"], true);
    assert_eq!(valid["decision"]["disposition"], "Fulfilled");
}

#[test]
fn local_inventory_and_covers_recover_when_diagnostics_are_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let apps = root.join("steamapps");
    fs::create_dir_all(apps.join("common/Example")).unwrap();
    fs::write(
        apps.join("libraryfolders.vdf"),
        format!("libraryfolders {{ 0 {{ path {} }} }}", value!(root)),
    )
    .unwrap();
    let manifest = apps.join("appmanifest_42.acf");
    fs::write(&manifest, "broken local fixture").unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let peer = Peer::new(move |method, bytes| {
        let event: Value = parse(bytes)?;
        if method == "libraries.diagnostic"
            && event["module"] == "streaming.steam-library"
            && event["event"]["reason"].is_string()
        {
            count.fetch_add(1, Ordering::Relaxed);
        }
        Err(Error::failed("test sink offline"))
    });
    let mut owner = open(
        &json(value!({"steam":{"roots":[root]},"diagnostics":true})).unwrap(),
        Some(peer),
    )
    .unwrap();
    let api = owner.as_mut();
    assert!(api.call("steam.default_roots", b"").is_err());
    assert!(api.call("steam.scan", br#"{"roots":[]}"#).is_err());
    let scan = read(api, "steam.scan");
    assert_eq!(scan["complete"], false);
    assert!(scan["warning"]["outcome"].is_string());
    assert!(!scan["warning"].to_string().contains(root.to_str().unwrap()));
    let partial = read(api, "steam.discover");
    assert_eq!(partial["result"]["Ok"]["coverage"], "Partial");
    assert_eq!(partial["decision"]["disposition"]["Changed"], "Degrade");
    assert_eq!(
        partial["decision"]["explanation"]["operation"],
        "library.discover"
    );
    assert!(calls.load(Ordering::Relaxed) > 0);
    fs::write(
        &manifest,
        r#"AppState { appid "42" name "Example" installdir "Example" LastPlayed "123" }"#,
    )
    .unwrap();
    let scan = read(api, "steam.scan");
    assert_eq!(scan["complete"], true);
    assert_eq!(scan["games"][0]["app_id"], 42);
    assert_eq!(scan["games"][0]["last_played"], 123);
    assert!(scan["warning"].is_null());
    let full = read(api, "steam.discover");
    assert_eq!(full["result"]["Ok"]["coverage"], "Complete");
    assert_eq!(full["result"]["Ok"]["entries"][0]["id"], "42");
    assert_eq!(full["decision"]["disposition"], "Fulfilled");
    let bad = request(
        api,
        "steam.artwork",
        value!({"id":"042","max_bytes":100000}),
    );
    assert_eq!(bad["result"], value!({"Err":null}));
    assert_eq!(bad["decision"]["disposition"]["Changed"], "FailOperation");
    let missing = request(api, "steam.artwork", value!({"id":"42","max_bytes":100000}));
    assert_eq!(missing["result"], value!({"Ok":null}));
    let grid = root.join("userdata/100/config/grid");
    fs::create_dir_all(&grid).unwrap();
    let image = apollo::tile_png(apollo::DESKTOP).unwrap();
    fs::write(grid.join("42p.png"), image).unwrap();
    let limited = request(api, "steam.artwork", value!({"id":"42","max_bytes":3}));
    assert_eq!(limited["result"], value!({"Ok":null}));
    let found = request(
        api,
        "steam.artwork",
        value!({"id":"42","max_bytes":image.len()}),
    );
    assert_eq!(found["result"]["Ok"]["provenance"], "UserOverride");
    assert_eq!(found["result"]["Ok"]["artwork"]["bytes"], value!(image));
    drop(owner);
    assert_eq!(Arc::strong_count(&calls), 1);
}

#[test]
fn no_implicit_scan_or_command_execution() {
    assert!(open(br#"{"steam":{"roots":["relative"]}}"#, None).is_err());
    assert!(open(br#"{"diagnostics":true}"#, None).is_err());
    let mut owner = open(b"{}", None).unwrap();
    let api = owner.as_mut();
    for method in [
        "steam.default_roots",
        "steam.scan",
        "steam.discover",
        "steam.artwork",
        "steam.launch",
    ] {
        assert!(api.call(method, b"").is_err());
    }
    for id in ["0", "042", "42 -other", "4294967296"] {
        assert!(request(api, "steam.launch_command", value!(id)).is_null());
    }
    assert_eq!(
        request(api, "steam.launch_command", value!("42")),
        value!(streaming_host_steam_library::launch_command("42"))
    );
    let mut absent = open(br#"{"steam":{"roots":[]}}"#, None).unwrap();
    assert_eq!(
        read(absent.as_mut(), "steam.discover")["result"]["Ok"]["coverage"],
        "Absent"
    );
}
