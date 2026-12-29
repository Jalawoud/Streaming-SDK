//! Check pure C ABI metadata against the public Rust projections.
use super::{Endpoint, Result, Value, bytes, call, json, parse};
use streaming_host_apollo as apollo;
use streaming_host_remote_sessions as remote;
use streaming_host_sdk::{
    client::{self, Entry},
    interfaces::Descriptor,
};

pub(super) fn run() -> Result<Value> {
    let mut metadata = Endpoint::open("libraries", b"{}")?;
    for denied in [
        json!({"protocol_caller":client::CALLER}),
        json!({"steam":"default"}),
        json!({"diagnostics":true}),
    ] {
        assert!(Endpoint::open("libraries", &bytes(denied)).is_err());
    }
    for method in [
        "remote.dispatch",
        "remote.catalog",
        "remote.control",
        "apollo.dispatch",
        "steam.default_roots",
        "steam.scan",
        "steam.discover",
        "steam.artwork",
        "steam.launch_command",
    ] {
        assert!(metadata.call(method, b"").is_err(), "{method}");
    }
    let remote = client::worker::router(remote::RemoteSessions).unwrap();
    let apollo = client::worker::router(apollo::Apollo).unwrap();
    for (method, expected) in [
        ("remote.descriptor", remote.descriptor()),
        ("apollo.descriptor", apollo.descriptor()),
    ] {
        let actual: Descriptor = serde_json::from_slice(&metadata.call(method, b"")?).unwrap();
        actual.validate().unwrap();
        assert_eq!(&actual, expected);
        assert_eq!(actual.id, client::INTERFACE);
        assert!(metadata.call(method, b"{}").is_err());
    }
    let schema = json!(apollo::schema());
    assert_eq!(parse(&metadata.call("apollo.schema", b"")?), schema);
    let field = |name: &str| {
        schema["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|field| field["key"] == name)
            .unwrap()
    };
    assert_eq!(schema["title"], "Apollo Backwards Compatibility");
    assert_eq!(field("mode")["kind"], "choice");
    assert_eq!(field("mode")["default"], "auto");
    assert_eq!(field("enable_pairing")["default"], true);
    assert_eq!(field("pairing_permissions")["default"], false);
    assert_eq!(field("fallback_mode")["default"], "1920x1080x60");
    let mode = "1920x1080x59.94";
    let launch = |value| json!(apollo::detect("/launch", |key| (key == "mode").then_some(value)));
    assert_eq!(launch("1920x1080x60"), "ordinary");
    assert_eq!(launch(mode), "exclusive");
    for requested in ["1920x1080x60", mode] {
        assert_eq!(
            call(
                &mut metadata,
                "apollo.detect",
                json!({"path":"/launch", "fields":{"mode":requested}})
            )?,
            launch(requested)
        );
    }
    assert!(apollo::parse_mode("0x1080x60").is_none());
    let display = apollo::parse_mode(mode).unwrap();
    assert_eq!(
        call(&mut metadata, "apollo.parse_mode", json!("0x1080x60"))?,
        Value::Null
    );
    assert_eq!(
        call(&mut metadata, "apollo.parse_mode", json!(mode))?,
        json!(display)
    );
    assert_eq!(
        (display.width, display.height, display.refresh_millihz),
        (1920, 1080, 59_940)
    );
    let rules = apollo::Pacing {
        launch_millihz: display.refresh_millihz,
        active: false,
        limit_framerate: false,
    }
    .rules();
    assert_eq!(
        call(
            &mut metadata,
            "apollo.rules",
            json!({"launch_millihz":59940,"active":false,"limit_framerate":false})
        )?,
        json!(rules)
    );
    assert_eq!(
        json!(rules),
        json!([{"minimum_millihz":59_500,"maximum_millihz":60_440,
        "encoding":"announced","budget_multiplier":1,"fractional_only":true}])
    );
    let project = |bits| {
        let grants = apollo::Grants(bits);
        [
            grants.catalog(),
            grants.view(),
            grants.allows(apollo::LAUNCH),
        ]
    };
    let grants = [0, apollo::LIST, apollo::VIEW, apollo::LAUNCH];
    let access = grants.map(project);
    for (bits, [catalog, view, allows]) in grants.into_iter().zip(access) {
        assert_eq!(
            call(
                &mut metadata,
                "apollo.grants",
                json!({"grants":bits,"mask":apollo::LAUNCH})
            )?,
            json!({"catalog":catalog, "view":view, "allows":allows})
        );
    }
    assert_eq!(
        access,
        [
            [false, false, false],
            [true, false, false],
            [true, true, false],
            [true, true, true]
        ]
    );
    assert!(apollo::is_uuid(apollo::INPUT_UUID));
    assert!(!apollo::is_uuid("ordinary"));
    assert!(apollo::special(apollo::INPUT));
    assert!(!apollo::special(42));
    for id in [apollo::INPUT_UUID, "ordinary"] {
        assert_eq!(
            call(&mut metadata, "apollo.is_uuid", json!(id))?,
            apollo::is_uuid(id)
        );
    }
    for id in [apollo::INPUT, 42] {
        assert_eq!(
            call(&mut metadata, "apollo.special", json!(id))?,
            apollo::special(id)
        );
    }
    let image = apollo::tile_png(apollo::INPUT).unwrap();
    assert_eq!(
        metadata.call("apollo.tile_png", &bytes(json!(apollo::INPUT)))?,
        image
    );
    assert!(metadata.call("apollo.tile_png", b"42")?.is_empty());
    assert_eq!(
        image,
        include_bytes!("../../../modules/host/apollo-compat/assets/input.png")
    );
    assert!(apollo::tile_png(42).is_none());
    let ids = remote::legacy_session_uuids();
    assert_eq!(
        parse(&metadata.call("remote.legacy_session_uuids", b"")?),
        json!(ids)
    );
    assert_eq!(ids.len(), 7);
    assert!(ids.iter().all(|id| apollo::is_uuid(id)));
    assert!(remote::reserved_title("  Remote Monitor"));
    assert!(!remote::reserved_title("My Monitor"));
    for title in ["  Remote Monitor", "My Monitor"] {
        assert_eq!(
            call(&mut metadata, "remote.reserved_title", json!(title))?,
            remote::reserved_title(title)
        );
    }
    let entries = [
        Entry {
            id: 4,
            uuid: "demo".into(),
            name: "Example".into(),
        },
        Entry {
            id: 2147483506,
            uuid: "9a1c5a25-58fe-40e0-b9aa-7d3f00000006".into(),
            name: "Remote Input".into(),
        },
    ];
    let mut catalog = remote::Catalog::default();
    let front = catalog.leading_controls(&entries);
    catalog.monitor = true;
    let all = catalog.leading_controls(&entries);
    assert_eq!([front, all], [1, 2]);
    for (monitor, count) in [(false, front), (true, all)] {
        assert_eq!(
            call(
                &mut metadata,
                "remote.leading_controls",
                json!({"facts":{"monitor":monitor}, "entries":entries})
            )?,
            count
        );
    }
    Ok(
        json!({"title":schema["title"],"signal":launch(mode),"rate":display.refresh_millihz,
        "rules":rules,"access":access,"input_bytes":image.len(),"legacy":ids,"leading":[front,all],
        "remote":remote.descriptor(),"apollo":apollo.descriptor()}),
    )
}
