//! One locked, statically linked SDK consumer. The owner alone creates the graph
//! and processes. This fixture accepts only a fixed role and bounded test data.
use serde_json::{Value, from_slice, json};
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex};
use streaming_abi as _;
use streaming_sdk::{Endpoint, Error, Result};

mod constants;
mod deferred;
mod encoder;
mod extension;
mod host_cases;
mod layers;
mod portable;
mod requests;
mod signed;

fn bytes(value: Value) -> Vec<u8> {
    serde_json::to_vec(&value).unwrap()
}

fn parse(data: &[u8]) -> Value {
    from_slice(data).unwrap()
}

fn read() -> Value {
    let mut header = [0; 4];
    io::stdin().read_exact(&mut header).unwrap();
    let size = u32::from_be_bytes(header) as usize;
    assert!((1..=60 * 1024).contains(&size));
    let mut body = vec![0; size];
    io::stdin().read_exact(&mut body).unwrap();
    parse(&body)
}

fn write(value: Value) {
    let body = bytes(value);
    assert!(body.len() <= 60 * 1024);
    let mut out = io::stdout().lock();
    out.write_all(&(body.len() as u32).to_be_bytes()).unwrap();
    out.write_all(&body).unwrap();
    out.flush().unwrap();
}

fn ok(value: Value) -> Value {
    json!({"result":{"Ok":value},"decision":{"disposition":"Fulfilled"}})
}

fn call(endpoint: &mut Endpoint, method: &str, input: Value) -> Result<Value> {
    endpoint
        .call(method, &bytes(input))
        .map(|data| parse(&data))
}

fn peer(name: &str, data: &[u8]) -> Result<Vec<u8>> {
    let reply = match name {
        "session.application" | "session.stream.install" => {
            assert_eq!(parse(data)["session_id"], 41);
            return Ok(Vec::new());
        }
        "session.application.cleanup" | "session.cleanup" => return Ok(Vec::new()),
        "session.prepare" => {
            assert_eq!(parse(data)["generation"], 4);
            ok(
                json!({"prefer_encoder":null, "stick_deadzone":1024, "rumble_percent":50,
                      "haptics_percent":null, "invert_left_y":false, "invert_right_y":null}),
            )
        }
        "session.event" => {
            assert_eq!(parse(data)["phase"], "ended");
            ok(Value::Null)
        }
        "session.audio_plan"
        | "session.gamepad_plan"
        | "session.input_plan"
        | "session.launch_plan" => {
            let stream = parse(data);
            assert_eq!(stream["session_id"], 41);
            assert_eq!(stream["generation"], 4);
            assert_eq!(stream["app_id"], 3);
            ok(match name {
                "session.audio_plan" => json!({"left_percent":74, "right_percent":82}),
                "session.gamepad_plan" => json!({"slots":3, "stick_deadzone":73,
                                                 "rumble_percent":50, "haptics_percent":90}),
                "session.input_plan" => json!({"pointer_percent":66}),
                _ => json!({"app_id":3, "generation":4,
                            "keep_visible":true, "disable_renderer_vsync":false}),
            })
        }
        "session.input" => {
            let mut event = parse(data);
            for axis in ["dx", "dy"] {
                event["PointerMove"][axis] =
                    json!(event["PointerMove"][axis].as_i64().unwrap() / 2);
            }
            event
        }
        "session.feedback" => {
            let mut feedback = parse(data);
            for key in ["low", "high"] {
                let sample = &mut feedback[0]["effect"]["Rumble"][key];
                *sample = json!(sample.as_u64().unwrap() / 2);
            }
            feedback
        }
        "available" => json!(parse(data) == "read"),
        "invoke" => ok(parse(data)["parameters"]["id"].clone()),
        "respond" => {
            let mut body = parse(data)["body"].clone();
            body.as_array_mut().unwrap().reverse();
            ok(json!({"status":"ok","content":"binary","body":body,"etag":"v2"}))
        }
        "validate" => {
            assert_eq!(parse(data), json!({}));
            json!({"result":true,"decision":{"disposition":"Fulfilled"}})
        }
        "action" => {
            let request = parse(data);
            assert_eq!(request["operation"], "sample");
            assert_eq!(request["device_handle"], "demo");
            assert_eq!(request["body"], json!([0, 255, 129, 5]));
            assert_eq!(request["size"], 4);
            assert!(request.get("transfer").is_none());
            json!({"result":{"reply":"00ff8105"},"decision":{"disposition":"Fulfilled"}})
        }
        "observer.observe" => {
            let record = parse(data);
            assert_eq!(record["source"]["connector"], 1);
            assert_eq!(record["attempt"], 7);
            match record["event"]["stage"].as_str().unwrap() {
                "before" => (),
                "after" => assert_eq!(record["event"]["result"]["status"], "no_frame"),
                _ => return Err(Error::new(1, "unexpected metadata")),
            }
            ok(Value::Null)
        }
        "worker.initialize" => {
            // Bare cancellation belongs to initialization only. Application
            // operation services must never become worker authority.
            assert_eq!(streaming_sdk::service("cancelled", b"")?, b"false");
            assert_eq!(streaming_sdk::service("worker.cancelled", b"")?, b"false");
            assert!(streaming_sdk::service("operation.cancelled", b"").is_err());
            Value::Null
        }
        "worker.cleanup" => {
            assert!(streaming_sdk::service("cancelled", b"").is_err());
            assert!(streaming_sdk::service("operation.cancelled", b"").is_err());
            Value::Null
        }
        "provider.call" => {
            assert_eq!(streaming_sdk::service("worker.cancelled", b"")?, b"false");
            assert!(streaming_sdk::service("cancelled", b"").is_err());
            assert!(streaming_sdk::service("operation.cancelled", b"").is_err());
            let request = parse(data);
            assert_eq!(request["operation"], "inc");
            let caller = request["caller"].as_str().unwrap();
            assert!(
                matches!(caller, "builtin:hostapp" | "builtin:moonlight")
                    || caller.ends_with(":fixture.consumer")
            );
            ok(json!(request["input"].as_i64().unwrap() + 1))
        }
        _ => return Err(Error::new(1, "unregistered test callback")),
    };
    Ok(bytes(reply))
}

fn recorded(log: &Arc<Mutex<Vec<String>>>) -> impl Fn(&str, &[u8]) -> Result<Vec<u8>> + 'static {
    let log = Arc::clone(log);
    move |method, data| {
        if method == "provider.call" {
            assert_eq!(
                log.lock().unwrap().first().map(String::as_str),
                Some("worker.initialize")
            );
        }
        log.lock().unwrap().push(method.to_owned());
        peer(method, data)
    }
}

fn local() -> Result<()> {
    let callbacks = Arc::new(Mutex::new(Vec::new()));
    let input = read();
    let stream = &input["stream"];
    let mut session = Endpoint::open_with(
        "session",
        &bytes(json!({
            "input":true,"feedback":true,"application":true,"stream_context":true,"cleanup":true
        })),
        recorded(&callbacks),
    )?;
    assert!(
        session
            .call("application", &bytes(stream.clone()))?
            .is_empty()
    );
    let plan = call(&mut session, "prepare", stream.clone())?;
    let motion = call(&mut session, "input", input["motion"].clone())?;
    let feedback = call(&mut session, "feedback", input["feedback"].clone())?;
    let event = call(
        &mut session,
        "event",
        json!({"stream":stream,"phase":"ended"}),
    )?;
    session.call("cleanup", b"")?;
    assert!(session.call("cleanup", b"").is_err());
    session.close()?;

    let mut protocol = Endpoint::open_with(
        "protocol",
        &bytes(json!({
            "service":{"id":"sample.data","major":1,"minor":2,"operations":["read","edit"]},
            "grants":[{"owner":"trusted","operations":["read"]}],
            "dynamic_availability":true,"binary":true
        })),
        recorded(&callbacks),
    )?;
    let request = &input["request"];
    let descriptor = parse(&protocol.call("descriptor", b"")?);
    let mut edit = request.clone();
    edit["operation"] = json!("edit");
    let mut newer = request.clone();
    newer["interface"]["min_minor"] = json!(3);
    for denied in [edit, newer] {
        let error = protocol.call("invoke", &bytes(denied)).unwrap_err();
        assert_eq!(error.message, "local service call outside registration");
    }
    let available = call(&mut protocol, "available", request.clone())?;
    let answer = call(&mut protocol, "invoke", request.clone())?;
    let binary = call(&mut protocol, "respond", request.clone())?;
    protocol.close()?;
    let mut listener = Endpoint::open_with(
        "protocol",
        br#"{"callbacks":["validate"]}"#,
        recorded(&callbacks),
    )?;
    let query = json!({"caller":"builtin:moonlight","operation":"validate","payload":{}});
    let dispatch = call(&mut listener, "dispatch", query.clone())?;
    let run = call(&mut listener, "run", query)?;
    listener.close()?;
    write(json!({
        "plan":plan, "motion":motion, "feedback":feedback, "event":event,
        "descriptor":descriptor, "available":available, "answer":answer, "binary":binary,
        "dispatch":dispatch, "run":run, "callbacks":*callbacks.lock().unwrap()
    }));
    Ok(())
}

fn publish(role: u8) -> Result<()> {
    let (domain, config, method, input) = match role {
        b'P' => (
            "protocol",
            json!({"callbacks":["validate","action"],"manifest":{"query":["theme"]}}),
            "publish",
            vec![],
        ),
        b'L' => (
            "session",
            json!({"worker":true,"cleanup":true}),
            "publish",
            bytes(json!({"interface":"example.session","mode":"listener"})),
        ),
        b'G' => (
            "session",
            json!({"worker": true}),
            "publish",
            bytes(json!({"interface":"example.controls","mode":"processing",
                "operations":["audio_plan","gamepad_plan","input_plan","launch_plan"]})),
        ),
        b'O' => ("interfaces", json!({}), "observer.serve", vec![]),
        b'D' => (
            "interfaces",
            json!({"lifecycle":true}),
            "provider.serve",
            bytes(json!({"id":"example.math","major":1,"minor":1,"operations":["inc","skip"]})),
        ),
        _ => unreachable!(),
    };
    let callbacks = Arc::new(Mutex::new(Vec::new()));
    let mut endpoint = Endpoint::open_with(domain, &bytes(config), recorded(&callbacks))?;
    endpoint.call(method, &input)?;
    if role == b'O' {
        assert_eq!(
            *callbacks.lock().unwrap(),
            ["observer.observe", "observer.observe"]
        );
    }
    if role == b'P' {
        assert_eq!(*callbacks.lock().unwrap(), ["validate", "action"]);
    }
    if role == b'L' {
        assert_eq!(
            *callbacks.lock().unwrap(),
            ["session.prepare", "session.event", "session.cleanup"]
        );
    }
    if role == b'G' {
        assert_eq!(
            *callbacks.lock().unwrap(),
            [
                "session.audio_plan",
                "session.gamepad_plan",
                "session.input_plan",
                "session.launch_plan"
            ]
        );
    }
    endpoint.close()
}

// This endpoint uses the SDK's own framed stdio service protocol. The caller
// has no way to choose a host operation or supply an identity.
fn services(registered: bool) -> Result<Vec<Value>> {
    let mut client = Endpoint::open("interfaces", br#"{"channel":"stdio"}"#)?;
    let mut results = Vec::new();
    for (method, argument) in [
        ("catalog.list", Value::Null),
        ("catalog.discover", json!(8)),
        ("hook.available", json!({"name":"compute"})),
        ("hook.broadcast", json!({"name":"compute","input":26})),
        ("hook.chain", json!({"name":"compute","input":37})),
        ("topic.publish", json!({"name":"score","input":44})),
        ("topic.publish", json!({"name":"score","input":99})),
        ("topic.latest", json!({"name":"score"})),
        ("topic.next", json!({"name":"score","after":2})),
        ("topic.next", json!({"name":"score","after":4})),
    ] {
        results.push(call(&mut client, method, argument)?);
    }
    requests::services(&mut client, registered)?;
    client.close()?;
    Ok(results)
}

fn main() -> Result<()> {
    assert_eq!(streaming_sdk::abi_version(), 1);
    if std::env::var_os("STREAMING_ENCODER_CHANNEL").is_some() {
        return encoder::serve();
    }
    if let Some(result) = deferred::start() {
        return result;
    }
    if let Some(result) = signed::start() {
        return result;
    }
    let mut role = [0];
    io::stdin().read_exact(&mut role).unwrap();
    write(json!({"role":role[0],"abi":1}));
    match role[0] {
        b'A' | b'B' | b'F' | b'W' => layers::serve(role[0]),
        b'V' => layers::exchange(),
        b'C' => constants::run(),
        b'J' => portable::run(),
        b'S' => local(),
        b'I' => {
            write(json!({"observations":services(false)?}));
            Ok(())
        }
        b'R' => requests::local(),
        b'M' => host_cases::media(),
        b'Z' => host_cases::metadata(),
        b'Q' | b'T' => requests::rust_peer(role[0] == b'T'),
        b'U' => requests::raw(),
        b'E' => extension::process(),
        b'P' | b'L' | b'O' | b'D' | b'G' => publish(role[0]),
        _ => Err(Error::new(1, "unknown role")),
    }?;
    // A one-shot client can finish while its peer is still retiring. Keep
    // the client alive for its own supervisor to collect the exit status.
    // The owner ends each test by closing stdin. Reject unexpected bytes.
    assert_eq!(io::stdin().read(&mut [0]).unwrap(), 0);
    Ok(())
}
