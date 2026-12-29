//! The ABI's foreign broker is an additional local hop inside this signed
//! worker. Every successful action still uses its actual private channel.
//! Neither callbacks nor test frames can name a different owner.
use super::{
    EffectiveGrants, Endpoint, PRIVATE, Result, Value, call, decode, encode, json, schema,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

fn frame(request: Value) -> Vec<u8> {
    let body = encode(request);
    let header = u32::try_from(body.len()).unwrap().to_be_bytes();
    [header.as_slice(), &body].concat()
}

fn dispatch(relay: &mut Endpoint, request: Value) -> Result<Value> {
    let packet = relay.call("broker.dispatch", &frame(request))?;
    let (prefix, body) = packet.split_at(4);
    assert_eq!(prefix, u32::try_from(body.len()).unwrap().to_be_bytes());
    Ok(decode(body))
}

pub(super) fn verify(grants: EffectiveGrants, register: bool) -> Result<()> {
    let active = Arc::new(AtomicBool::new(true));
    let enabled = active.clone();
    let mut relay = Endpoint::open_with("state", br#"{"channel":"broker"}"#, move |op, data| {
        let payload = decode(data);
        if op == "broker.active" {
            return Ok(encode(json!(enabled.load(Ordering::Acquire))));
        }
        if op == "broker.allows" {
            let permitted = payload["worker"]
                .as_str()
                .is_some_and(|method| grants.allows("streaming.worker", 1, method));
            return Ok(encode(json!(permitted)));
        }
        let method = match op {
            "broker.get" => "get",
            "broker.list" => "list",
            "broker.apply" => "apply",
            "broker.settings.register" => "settings.register",
            "broker.settings.snapshot" => "settings.snapshot",
            _ => unreachable!(),
        };
        let mut owner = Endpoint::open("state", PRIVATE)?;
        let reply = call(&mut owner, method, payload)?;
        owner.close()?;
        Ok(encode(json!({"Ok":reply})))
    })?;
    if register {
        let request =
            json!({"SettingsPublish":{"schema":schema().to_string(),"peer_edits":"allow"}});
        assert_eq!(
            dispatch(&mut relay, request)?,
            json!({"Ok":{"SettingsPublished":{"Ok":null}}})
        );
    }
    let values = dispatch(&mut relay, json!("SettingsSnapshot"))?;
    assert_eq!(
        values["Ok"]["SettingsSnapshot"]["Ok"]["values"]["level"],
        if register { 35 } else { 31 }
    );
    let keys = dispatch(&mut relay, json!({"List":{"prefix":"profile/"}}))?;
    assert_eq!(keys, json!({"Ok":{"Keys":["profile/committed"]}}));
    let key = json!({"key":"profile/committed"});
    assert_eq!(
        dispatch(&mut relay, json!({"Get":key}))?,
        json!({"Ok":{"Value":[1]}})
    );
    let batch = json!({"Apply":{"checks":[{"key":"profile/committed","expected":[1]}],
        "changes":[{"Put":{"key":"receipt","value":[5,0,7]}}]}});
    assert_eq!(dispatch(&mut relay, batch)?, json!({"Ok":"Done"}));
    let mut store = Endpoint::open("state", PRIVATE)?;
    assert_eq!(
        call(&mut store, "get", json!({"key":"receipt"}))?,
        json!([5, 0, 7])
    );
    store.close()?;
    // A separate grant would be needed for the protected namespace.
    assert_eq!(
        dispatch(&mut relay, json!({"SecretGet":key}))?,
        json!({"Err":"Unavailable"})
    );
    active.store(false, Ordering::Release);
    let frame = frame(json!({"Get":key}));
    for expected in ["worker frame rejected", "worker connection retired"] {
        assert_eq!(
            relay.call("broker.dispatch", &frame).unwrap_err().message,
            expected
        );
    }
    relay.close()
}
