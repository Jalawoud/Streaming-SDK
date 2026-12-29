//! Pure host protocol rules on synthetic data. No listener or route is installed.
use super::{Value, json};
use streaming_host_sdk::client::{self as api, hooks};
use streaming_host_sdk::stream::GamepadFamily;

fn discovery() -> Value {
    use api::{Discovery, DiscoveryFacts, SessionAction, SessionBindings};
    let menu: SessionBindings = serde_json::from_value(json!({
        "buttons":[
            {"action":"input","entry":{"id":17,"uuid":"aBcd","name":"Input"},"aliases":[117],"visibility":"input_enabled"},
            {"action":"resume","entry":{"id":23,"uuid":"other","name":"Resume"}}
        ],
        "reserved_titles":["Input"]
    })).unwrap();
    let input = menu.button(SessionAction::Input).unwrap();
    assert!(menu.button(SessionAction::Monitor).is_none());
    assert_eq!(menu.by_id(input.entry.id), Some(SessionAction::Input));
    assert!(menu.by_id(9).is_none() && menu.by_uuid("unknown").is_none());
    assert!(menu.reserved_title("  INPUT") && !menu.reserved_title("Input 2"));
    let launchers: Vec<_> = menu.launchers().map(|(key, b)| (key, b.entry.id)).collect();
    let mut facts = DiscoveryFacts::default();
    let idle = Discovery::ordinary(&facts);
    facts.current = Some(input.entry.clone());
    let active = Discovery::ordinary(&facts);
    json!({"alias":menu.by_id(117),"uuid":menu.by_uuid("AbCd"),"launchers":launchers,
           "states":[[idle.game,idle.state],[active.game,active.state]]})
}

fn policy() -> Value {
    use api::{Check, DevicePolicy, Rule, operations};
    let rule = |field: &str, require| Rule {
        operation: operations::VIEW.into(),
        field: field.into(),
        require,
    };
    let policy = DevicePolicy {
        rules: vec![
            rule("wanted", Check::Equals(json!(true))),
            rule("tier", Check::OneOf(vec![json!("local"), json!("test")])),
            rule("bits", Check::AllBits(3)),
            rule("bits", Check::AnyBits(12)),
        ],
        ..Default::default()
    };
    let permits = |input| policy.permits(operations::VIEW, &serde_json::from_value(input).unwrap());
    let bits = [
        json!(7),
        json!(11),
        json!(3),
        json!(6),
        json!(1u64 << 34),
        json!("7"),
    ]
    .map(|value| permits(json!({"wanted":true,"tier":"local","bits":value})));
    assert!(!permits(json!({"wanted":true,"tier":"test"})));
    assert!(!permits(json!({"wanted":true,"tier":"other","bits":7})));
    assert!(!permits(json!({"wanted":false,"tier":"local","bits":7})));
    let guard = hooks::Guard {
        stage: hooks::Stage::BeforeLaunch,
        operation: Some(operations::LAUNCH.into()),
        app_id: Some(17),
        require: hooks::Requirement::Paired,
    };
    let event = hooks::Event {
        request_id: 3,
        stage: guard.stage,
        operation: operations::LAUNCH.into(),
        encrypted: true,
        device: None,
        connected: false,
        app_id: Some(17),
        outcome: None,
    };
    assert!(guard.applies(&event));
    assert!(!guard.applies(&hooks::Event {
        app_id: None,
        ..event.clone()
    }));
    assert!(!guard.applies(&hooks::Event {
        operation: operations::VIEW.into(),
        ..event.clone()
    }));
    assert!(!guard.applies(&hooks::Event {
        stage: hooks::Stage::AfterLaunch,
        ..event
    }));
    let stages: Vec<_> = hooks::Stage::ALL
        .iter()
        .map(|s| (s.hook().name(), s.accepts_checks()))
        .collect();
    json!({"allowed":bits,"hooks":stages})
}

fn route() -> Value {
    use api::{ActionRequest, ByteRange, Content, Response, Source, Success};
    let path = "/v1/art/{id:digits}/{shape=tile|portrait}";
    let get = |s: &str| Source::Get(s.into());
    let route = get(path);
    assert_eq!(route.path(), Some(path));
    assert!(Source::FrameSent.path().is_none());
    assert!(Source::valid_template(path));
    assert!(!Source::valid_template("/v1/{id}/{id}"));
    assert!(route.overlaps(&get("/v1/art/{entry}/tile")));
    assert!(!route.overlaps(&get("/v1/art/{entry}/wide")));
    assert!(!route.overlaps(&Source::Post(path.into())));
    let captures = route.parameters(&get("/v1/art/%31%37/tile")).unwrap();
    assert!(route.parameters(&get("/v1/art/abc/tile")).is_none());
    assert!(route.parameters(&get("/v1/art/17/wide")).is_none());
    let mut request = ActionRequest {
        body: br#"{"selection":17}"#.to_vec(),
        ..Default::default()
    };
    let parsed = request.json().unwrap();
    request.body.pop();
    assert!(request.json().is_none());
    let replies = [
        Response::new(Content::Binary, [0, 255]),
        Response::text("ready"),
        Response::json(&parsed),
    ];
    assert!(
        replies
            .iter()
            .all(|r| r.status == Success::Ok && r.etag.is_none() && r.numbers.is_empty())
    );
    let from = |first, last| ByteRange::From { first, last }.resolve(100);
    let ranges = [
        from(20, Some(25)),
        from(92, Some(u64::MAX)),
        ByteRange::Suffix(4).resolve(100),
        from(100, None),
        ByteRange::Suffix(4).resolve(0),
    ];
    json!({"captures":captures,"ranges":ranges,
           "replies":replies.map(|r| (r.content,r.body))})
}

fn launch() -> Value {
    use api::{Agreement, Attribute, ControlDelivery, DisplayMode, GamepadMode};
    let mode = DisplayMode {
        width: 1920,
        height: 1080,
        refresh_millihz: 59_940,
    };
    assert_eq!(mode.scaled(100), Some(mode));
    assert!(mode.scaled(0).is_none() && mode.scaled(u32::MAX).is_none());
    assert_eq!(GamepadMode::XboxOne.family(), Some(GamepadFamily::Xbox));
    assert_eq!(
        GamepadMode::DualSense.family(),
        Some(GamepadFamily::PlayStation)
    );
    assert_eq!(GamepadMode::Switch.family(), Some(GamepadFamily::Nintendo));
    assert!(GamepadMode::Disabled.family().is_none());
    let attr = |key: &str, value: &str| Attribute {
        key: key.into(),
        value: value.into(),
    };
    let checks = [
        (Agreement::Exact(attr("version", "2")), "2", "02"),
        (
            Agreement::Unsigned {
                key: "percent".into(),
                min: 5,
                max: 50,
            },
            "50",
            "51",
        ),
        (Agreement::AllBits(attr("features", "5")), "7", "3"),
        (
            Agreement::Token(attr("video", "quality=high")),
            "hdr; quality=high,rate=60",
            "quality=high;quality=low",
        ),
    ];
    let agreements = checks
        .each_ref()
        .map(|(test, yes, no)| (test.key(), test.matches(yes), test.matches(no)));
    let lanes = [
        ControlDelivery::Unsequenced,
        ControlDelivery::Sequenced(5),
        ControlDelivery::Reliable(9),
    ]
    .map(ControlDelivery::lane);
    let adjustments = [
        api::Adjustment::Bitrate(4_000_000),
        api::Adjustment::Fec(15),
    ]
    .map(api::Adjustment::kind);
    json!({"fps":mode.fps(),"scaled":mode.scaled(75),"agreements":agreements,"lanes":lanes,"adjustments":adjustments})
}

fn packets() -> Value {
    use api::{FrameSent, SentDatagram};
    let frame = FrameSent {
        index: 2,
        rtp_timestamp: 3,
        first_sequence: 65535,
        last_sequence: 0,
    };
    let data = SentDatagram {
        sequence: 65535,
        udp_bytes: 1200,
        begin_ns: 9000,
        end_ns: 9112,
        repair: false,
        keyframe: true,
    };
    let parity = SentDatagram {
        sequence: 0,
        udp_bytes: 680,
        begin_ns: 9120,
        end_ns: 9121,
        repair: true,
        ..data
    };
    assert!(frame.encode_datagrams(&[data]).is_none());
    for invalid in [
        SentDatagram {
            sequence: 1,
            ..parity
        },
        SentDatagram {
            begin_ns: 9100,
            ..parity
        },
        SentDatagram {
            keyframe: false,
            ..parity
        },
        SentDatagram {
            udp_bytes: 0,
            ..parity
        },
    ] {
        assert!(frame.encode_datagrams(&[data, invalid]).is_none());
    }
    json!(frame.encode_datagrams(&[data, parity]).unwrap())
}

fn public() -> [u32; 7] {
    unsafe extern "C" {
        fn fixture_public(observed: *mut u32);
    }
    let mut statuses = [u32::MAX; 7];
    // SAFETY: public.c writes seven integers synchronously and releases all handles before returning.
    unsafe { fixture_public(statuses.as_mut_ptr()) };
    statuses
}

pub(super) fn run() -> Value {
    json!({"public":public(),"discovery":discovery(),"policy":policy(),"route":route(),
           "launch":launch(),"packets":packets()})
}
