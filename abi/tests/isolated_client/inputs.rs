//! Bundled tables only. No devices, mutable preferences or module store.
use super::{Endpoint, Result, Value, call, json, parse};

pub(super) fn run() -> Result<Value> {
    let mut api = Endpoint::open("keymap", b"{}")?;
    let host = api.call("bundled_keys", b"")?;
    assert_eq!(host, api.call("keys", b"")?);
    let host = parse(&host);
    let host = host.as_array().unwrap();
    assert!(host.contains(&json!([65, 4, 30])) && host.contains(&json!([163, 228, 97])));
    let keys = api.call("bundled_client", b"")?;
    assert_eq!(keys, api.call("client", b"")?);
    let rows = parse(&keys);
    let rows = rows.as_array().unwrap();
    assert!(rows.contains(&json!([4, 65])) && rows.contains(&json!([228, 163])));
    assert_eq!(call(&mut api, "vk", json!(4))?, 65);
    assert_eq!(call(&mut api, "vk", json!(512))?, Value::Null);
    assert!(api.call("policy.prepare", b"")?.is_empty());
    for (method, request, reply) in [
        ("policy.disconnect", json!(0x330), json!(true)),
        ("policy.disconnect", json!(0x320), json!(false)),
        ("policy.shortcut", json!(122), json!(122)),
        ("policy.shortcut", json!(113), Value::Null),
        ("policy.button", json!({"which":1,"swap":true}), json!(3)),
        (
            "policy.wheel",
            json!({"value":i32::MIN,"reverse":true}),
            json!(127),
        ),
    ] {
        assert_eq!(call(&mut api, method, request)?, reply, "{method}");
    }
    let frame = json!({"buttons":16,"mapped":16,"lx":7000,"ly":-7000,"enabled":true,"mouse":false});
    let motion = call(&mut api, "policy.controller", frame)?;
    assert_eq!(
        motion,
        json!({"x":0,"y":0,"hold":true,"mouse":false,"left":false,"right":false,"stats":false})
    );
    let frame = json!({"buttons":4096,"mapped":4096,"held_ns":800000000,"lx":7000,"ly":-7000,"enabled":true,"mouse":false});
    let toggled = call(&mut api, "policy.controller", frame)?;
    assert_eq!(
        toggled,
        json!({"x":2,"y":2,"hold":false,"mouse":true,"left":true,"right":false,"stats":false})
    );
    let mut packet = 42u32.to_le_bytes().to_vec();
    packet.extend(
        [i16::MIN, i16::MAX, 0, -1, 0, 0]
            .into_iter()
            .flat_map(i16::to_le_bytes),
    );
    assert!(
        api.call("policy.waveform", &packet[..packet.len() - 1])
            .is_err()
    );
    let returned = api.call("policy.waveform", &packet)?;
    assert_eq!(returned, packet[4..]);
    Ok(
        json!({"keys":rows.len(),"host_keys":host.len(),"pressed":motion,"released":toggled,"pcm":returned}),
    )
}
