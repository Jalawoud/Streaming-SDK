//! The worker receives no sockets. Every transfer uses the inherited broker.
use super::{Endpoint, Result, Value, bytes, call, enabled, json, parse, streaming};
use ed25519_dalek::{Signature, VerifyingKey};
use std::net::SocketAddr;

fn open(endpoint: &mut Endpoint, lane: &Value) -> Result<Value> {
    let address: SocketAddr = serde_json::from_value(lane["peer"].clone()).unwrap();
    assert!(address.ip().is_loopback());
    let method = if lane["udp"] == true {
        "connect_udp"
    } else {
        "connect_tcp"
    };
    let mut request = json!({"address":address, "purpose":"invalid\npurpose"});
    assert!(call(endpoint, method, request.clone()).is_err());
    request["purpose"] = lane["purpose"].clone();
    call(endpoint, method, request)
}

fn round_trip(net: &mut Endpoint, id: u64, lane: &Value, pin: &VerifyingKey) -> Result<()> {
    // No bytes can be ready until the server sees its fresh challenge.
    let idle = net.call(&format!("try_recv.{id}"), b"64").unwrap_err();
    assert_eq!(parse(idle.message.as_bytes())["kind"], "WouldBlock");
    let challenge: [u8; 32] = serde_json::from_value(lane["challenge"].clone()).unwrap();
    assert_eq!(
        parse(&net.call(&format!("send.{id}"), &challenge)?),
        challenge.len()
    );
    assert!(parse(&net.call(&format!("flush.{id}"), b"")?).is_null());
    let mut response = Vec::new();
    while response.len() < 64 {
        let limit = bytes(json!(64 - response.len()));
        let chunk = net.call(&format!("recv.{id}"), &limit)?;
        assert!(!chunk.is_empty());
        response.extend_from_slice(&chunk);
        if lane["udp"] == true {
            assert_eq!(response.len(), 64);
        }
    }
    let proof = Signature::from_slice(&response).unwrap();
    pin.verify_strict(&challenge, &proof).unwrap();
    assert!(pin.verify_strict(b"wrong request", &proof).is_err());
    assert!(parse(&net.call(&format!("close.{id}"), b"")?).is_null());
    assert!(net.call(&format!("send.{id}"), b"closed").is_err());
    Ok(())
}

pub(super) fn exercise(task: &Value) -> Result<Value> {
    assert!(enabled(streaming::STREAMING_ENV));
    assert!(enabled(streaming::RECEIVE_ENV));
    assert_eq!(task["scoped"], enabled(streaming::SCOPED_NETWORK_ENV));
    #[cfg(windows)]
    for name in [
        streaming::STREAMING_READ_ENV,
        streaming::STREAMING_WRITE_ENV,
    ] {
        assert!(std::env::var_os(name).is_some());
    }
    let public: [u8; 32] = serde_json::from_value(task["pin"].clone()).unwrap();
    let pin = VerifyingKey::from_bytes(&public).unwrap();
    let mut endpoint = Endpoint::open("network", br#"{"worker":true}"#)?;
    let mut result = vec![];
    for lane in task["lanes"].as_array().unwrap() {
        let opened = open(&mut endpoint, lane)?;
        if lane["allowed"] == true {
            assert_eq!(opened["status"], "ok");
            assert_eq!(opened["peer"], lane["peer"]);
            assert!(opened["local"].is_null());
            round_trip(&mut endpoint, opened["id"].as_u64().unwrap(), lane, &pin)?;
            result.push(json!({"verified":true}));
        } else {
            assert_eq!(opened["status"], "denied");
            assert!(opened["audit_id"].as_u64().is_some());
            assert!(opened["id"].is_null());
            result.push(opened);
        }
    }
    endpoint.close()?;
    Ok(Value::Array(result))
}
