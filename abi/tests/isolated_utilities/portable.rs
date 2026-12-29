//! A local portable-v1 instance inside the worker. None of the callback
//! objects or addresses belong to the launcher or cross the worker pipe.
use super::{Endpoint, Result, Value, bytes, call, json, parse, read, write};
use std::sync::{Arc, Mutex};
use streaming_portable::{
    bindings::{Completion, Diagnostic, Error, Outcome, Request, Status},
    ffi::{VS_APP_RUNNING, VS_DENIED, VS_NV12},
};
use streaming_sdk::view_bytes;

fn packet(header: Value, body: &[u8]) -> Vec<u8> {
    let mut data = bytes(header);
    data.push(b'\n');
    data.extend_from_slice(body);
    data
}

fn split(packet: &[u8]) -> (Value, &[u8]) {
    let mark = packet.iter().position(|&byte| byte == b'\n').unwrap();
    (parse(&packet[..mark]), &packet[mark + 1..])
}

fn request(version: u32, data: &[u8]) -> Vec<u8> {
    let op = Request::new("test.local", version, "swap", data);
    packet(
        json!({"interface":op.interface_id,"major":op.major,"operation":op.operation,"capacity":3}),
        op.data,
    )
}

fn response(method: &str, input: &[u8]) -> Result<Vec<u8>> {
    let value = match method {
        "portable.prepare" => {
            let fields = parse(input);
            assert_eq!(fields["stream"]["session_id"], 41);
            assert_eq!(fields["services"], false);
            let reply = Completion::fulfilled(62u32).map(|raw| raw / 2);
            assert_eq!(reply.outcome, Outcome::Fulfilled);
            json!({"rumble_percent":reply.value})
        }
        "portable.event" => {
            let fields = parse(input);
            assert_eq!(fields["phase"], VS_APP_RUNNING);
            assert_eq!(fields["stream"]["generation"], 4);
            Value::Null
        }
        "portable.observe" => {
            let header = parse(input);
            assert_eq!(header["media"]["sequence"], 77);
            assert_eq!(header["media"]["format"], VS_NV12);
            assert_eq!(header["media"]["planes"][1]["stride"], 2);
            assert_eq!(view_bytes("plane0")?, [12, 13, 14, 15]);
            assert_eq!(view_bytes("plane1")?, [99, 101]);
            assert!(view_bytes("plane2").is_err());
            Value::Null
        }
        "portable.invoke" => {
            let (metadata, data) = split(input);
            assert_eq!(metadata["major"], 1);
            assert_eq!(metadata["operation"], "swap");
            if data.is_empty() {
                let error = Error::new(Status::Denied, "Empty test input", "No bytes reversed")
                    .with_audit_id(43);
                let failure = json!({"action":"failure","status":error.status as i32,
        "diagnostic":{"reason":error.diagnostic.reason,"effect":error.diagnostic.effect,
                      "audit_id":error.diagnostic.audit_id}});
                return Ok(packet(failure, &[]));
            }
            assert_eq!(data, [5, 0, 9]);
            let diagnostic =
                Diagnostic::new("Fixture output order", "Reversed test bytes").with_audit_id(42);
            let degraded = json!({"action":"degraded","value":3,"diagnostic":{
                        "reason":diagnostic.reason,"effect":diagnostic.effect,"audit_id":diagnostic.audit_id}});
            return Ok(packet(degraded, &[data[2], data[1], data[0]]));
        }
        "portable.close" => {
            assert!(input.is_empty());
            Value::Null
        }
        _ => panic!("unexpected private portable method {method}"),
    };
    Ok(bytes(json!({"action":"fulfilled","value":value})))
}

pub(super) fn run() -> Result<()> {
    let stream = read();
    let callbacks = Arc::new(Mutex::new(Vec::new()));
    let history = callbacks.clone();
    let mut endpoint = Endpoint::open_with(
        "portable",
        br#"{"observe":["raw"],"invoke":[{"interface":"test.local","major":1,"operation":"swap"}]}"#,
        move |method, input| {
            history.lock().unwrap().push(method.to_owned());
            response(method,input)
        },
    )?;
    let startup = parse(&endpoint.call("attach", b"")?);
    assert_eq!(startup["result"]["action"], "fulfilled");
    assert_eq!(parse(&endpoint.call("capabilities", b"")?)["observe"], true);
    let plan = call(&mut endpoint, "prepare", json!({"stream":stream}))?;
    let event = call(
        &mut endpoint,
        "event",
        json!({"stream":stream,"phase":VS_APP_RUNNING}),
    )?;
    assert_eq!(event["action"], "fulfilled");
    let raw = json!({"stream":stream,"media":{"kind":"raw","sequence":77,"timestamp_ns":330,
        "width":2,"height":2,"format":VS_NV12,
        "planes":[{"stride":2,"size":4},{"stride":2,"size":2}]}});
    let frame = packet(raw, &[12, 13, 14, 15, 99, 101]);
    assert_eq!(
        parse(&endpoint.call("observe", &frame)?)["action"],
        "fulfilled"
    );
    assert!(view_bytes("plane0").is_err());
    let denied = endpoint.call("invoke", &request(2, &[5, 0, 9]))?;
    let (refused, body) = split(&denied);
    assert_eq!(refused["status"], VS_DENIED);
    assert!(body.is_empty());
    let invalid = endpoint.call("invoke", &request(1, &[]))?;
    let (failure, body) = split(&invalid);
    assert_eq!(failure["status"], VS_DENIED);
    assert_eq!(failure["diagnostic"]["audit_id"], 43);
    assert!(body.is_empty());
    let reply = endpoint.call("invoke", &request(1, &[5, 0, 9]))?;
    let (decision, body) = split(&reply);
    assert_eq!(decision["action"], "degraded");
    assert_eq!(parse(&endpoint.call("close", b"")?)["action"], "fulfilled");
    assert!(endpoint.call("capabilities", b"").is_err());
    drop(endpoint);
    write(
        json!({"trace":*callbacks.lock().unwrap(),"rumble":plan["value"]["rumble_percent"],
        "refusal":failure["diagnostic"]["audit_id"],"reply":body,"audit":decision["diagnostic"]["audit_id"]}),
    );
    Ok(())
}
