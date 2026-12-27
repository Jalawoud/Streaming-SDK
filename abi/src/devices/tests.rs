use super::*;
use host::stream::{GamepadEffect, GamepadFamily};
use serde_json::Value;

fn authorize(data: &[u8]) -> Result<Vec<u8>> {
    let request: Value = parse(data)?;
    json(object!({"allow":true, "operation":request["operation"]}))
}

fn test_host() -> Peer {
    Peer::new(|method, input| match method {
        "devices.authorize" => authorize(input),
        _ => Err(Error::unsupported()),
    })
}

fn call(api: &mut dyn Endpoint, method: &str, data: Value) -> Value {
    let reply = api.call(method, &json(data).unwrap()).unwrap();
    if reply.is_empty() {
        Value::Null
    } else {
        parse(&reply).unwrap()
    }
}
fn get(api: &mut dyn Endpoint, method: &str) -> Value {
    parse(&api.call(method, &[]).unwrap()).unwrap()
}

#[test]
fn decoder_routes_and_snapshot_controls() {
    let mut api = open(b"{}", None).unwrap();
    let d = &mut *api;
    for (kind, data, expected) in [
        (7, vec![255, 255, 0, 8], "event"),
        (7, vec![1], "invalid"),
        (13, vec![0, 0], "ignored"),
        (999, vec![], "unsupported"),
    ] {
        let packet = call(d, "decode", object!({"kind":kind, "data":data}));
        assert_eq!(packet["packet"], expected);
        if expected == "event" {
            assert_eq!(packet["event"], object!({"PointerMove":{"dx":-1,"dy":8}}));
        }
    }
    let state = call(
        d,
        "snapshot.updated",
        object!({"snapshot":{"buttons":9},"event":{"GamepadButton":{"pad":0,"usage":1,"pressed":true}}}),
    );
    assert_eq!(state["buttons"], 0x1009);
    assert_eq!(call(d, "snapshot.hat", state), object!([1, -1]));
    assert_eq!(
        call(
            d,
            "snapshot.updated",
            object!({"snapshot":{},"event":{"GamepadArrival":{"pad":0}}})
        ),
        Value::Null
    );
    assert!(
        d.call(
            "snapshot.updated",
            br#"{"snapshot":{},"event":{"GamepadButton":{"pad":0,"usage":0,"pressed":true}}}"#
        )
        .is_err()
    );
    assert_eq!(get(d, "snapshot.buttons")[0], object!([0x1000, 0x130]));
}

#[test]
fn portable_hid_preserves_feedback_and_slot() {
    let mut api = open(b"{}", None).unwrap();
    let d = &mut *api;
    let caps = GamepadCapabilities {
        rumble: true,
        ..Default::default()
    };
    call(
        d,
        "report.open",
        object!({"address":[1,2,3,4,5,6],"pad":1,"capabilities":caps}),
    );
    assert!(
        d.call("report.apply", br#"{"GamepadArrival":{"pad":0}}"#)
            .is_err()
    );
    call(
        d,
        "report.apply",
        object!({"GamepadButton":{"pad":1,"usage":1,"pressed":true}}),
    );
    let input = d.call("report.input", &[]).unwrap();
    assert_eq!(
        (input.len(), input[0], input[7], input[8]),
        (64, 1, 1, 0x28)
    );
    assert_eq!(d.call("report.input", &[]).unwrap()[7], 2);
    assert_eq!(call(d, "report.feature", object!(9))[6], 6);
    assert_eq!(call(d, "report.feature", object!(0)), Value::Null);
    assert_eq!(
        d.call("report.descriptor", &[]).unwrap(),
        sdk::dualsense_report::DESCRIPTOR
    );
    let mut bytes = [0; 48];
    bytes[..2].copy_from_slice(&[8, 2]);
    assert_eq!(
        d.call("report.accepts_sensor_command", &bytes).unwrap(),
        b"true"
    );
    bytes[..5].copy_from_slice(&[2, 1, 0, 2, 3]);
    let effects: Vec<GamepadEffect> = parse(&d.call("report.output", &bytes).unwrap()).unwrap();
    assert_eq!(
        effects,
        [GamepadEffect::Rumble {
            low: 771,
            high: 514
        }]
    );
    assert_eq!(d.call("report.output", &bytes[..4]).unwrap(), b"[]");
    d.call("report.close", &[]).unwrap();
    assert!(d.call("report.input", &[]).is_err());
}

#[test]
fn standalone_pad_polls_and_feedback() {
    let mut api = open(b"{}", Some(test_host())).unwrap();
    let d = &mut *api;
    assert_eq!(
        call(d, "profile.from_family", object!(GamepadFamily::Xbox)),
        "XboxSeries"
    );
    assert_eq!(
        call(d, "profile.from_sdl", object!("dualshock_3")),
        "DualShock4"
    );
    let mut open = object!({"pad":2,"bus_id":"1-abc","address":[1,2,3,4,5,6],"capabilities":GamepadCapabilities{rumble:true,..Default::default()}});
    call(d, "pad.open", open.clone());
    assert_eq!(get(d, "pad.profile"), "DualSense");
    assert_eq!(get(d, "pad.info")["number"], 3);
    call(
        d,
        "pad.apply_sdl",
        object!({"buttons":0,"axes":[0,0,0,0,0,0]}),
    );
    call(
        d,
        "pad.apply",
        object!({"GamepadButton":{"pad":2,"usage":1,"pressed":true}}),
    );
    assert!(
        d.call("pad.apply", br#"{"GamepadArrival":{"pad":1}}"#)
            .is_err()
    );
    let read = call(
        d,
        "pad.transfer",
        object!({"endpoint":1,"input":true,"length":64}),
    );
    assert_eq!(read["data"][8], 0x28);
    assert_eq!(get(d, "pad.reads"), 1);
    let mut data = vec![0; 48];
    data[..5].copy_from_slice(&[2, 1, 0, 3, 4]);
    let write = call(
        d,
        "pad.transfer",
        object!({"endpoint":2,"input":false,"length":48,"data":data}),
    );
    assert_eq!(write["actual"], 48);
    assert_eq!(
        get(d, "pad.feedback"),
        object!([{"Rumble":{"high":771,"low":1028}}])
    );
    assert_eq!(get(d, "pad.feedback"), object!([]));
    d.call("pad.close", &[]).unwrap();
    open["profile"] = object!("XboxSeries");
    call(d, "pad.open", open);
    assert_eq!(get(d, "pad.profile"), "XboxSeries");
    assert_eq!(get(d, "pad.reads"), 0);
}

mod provider;

#[cfg(target_os = "linux")]
mod linux;
