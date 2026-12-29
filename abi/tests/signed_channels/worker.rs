//! A single embedded-ABI test worker. All peer addresses and test pins come
//! from the signed deployment's private state or a live scoped invocation.
use serde_json::{Value, json};
use std::{
    env,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};
use streaming_abi as _;
use streaming_host_sdk::{
    network::streaming,
    privileges::{EffectiveGrants, Level},
    state::worker,
};
use streaming_sdk::{Endpoint, Result, service};

mod network;
mod protected;

fn bytes(value: Value) -> Vec<u8> {
    serde_json::to_vec(&value).unwrap()
}

fn parse(data: &[u8]) -> Value {
    serde_json::from_slice(data).unwrap()
}

fn call(endpoint: &mut Endpoint, method: &str, input: Value) -> Result<Value> {
    endpoint
        .call(method, &bytes(input))
        .map(|reply| parse(&reply))
}

fn enabled(name: &str) -> bool {
    env::var_os(name).as_deref() == Some("1".as_ref())
}

fn context() -> Result<()> {
    assert_eq!(parse(&service("worker.cancelled", b"")?), false);
    service("worker.reserve", br#""independent""#)?;
    service("worker.defer_cleanup", br#""channels""#)?;
    service(
        "worker.log",
        br#"{"level":"Info","message":"Checking signed worker channels"}"#,
    )?;
    Ok(())
}

fn one_shot(grants: EffectiveGrants) -> Result<()> {
    assert_eq!(
        env::var_os(worker::COMPLETION_ENV).as_deref(),
        Some("2".as_ref())
    );
    assert!(enabled(worker::INTERFACE_OUTCOMES_ENV));
    let (tx, rx) = mpsc::sync_channel(1);
    let rx = Mutex::new(rx);
    let cleanup = Arc::new(Mutex::new(false));
    let seen = cleanup.clone();
    let mut endpoint = Endpoint::open_with(
        "state",
        br#"{"channel":"worker"}"#,
        move |name, data| match name {
            "worker.run" => {
                context()?;
                service("worker.spawn_helper", br#"{"name":"proof","capacity":1}"#)?;
                service("worker.send.proof", b"ping")?;
                rx.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap();
                let mut state = Endpoint::open("state", br#"{"channel":"stdio"}"#)?;
                assert_eq!(
                    parse(&state.call("worker.supports_reported_invocation", b"")?),
                    true
                );
                if grants.allows("streaming.worker", 1, "protected") {
                    assert_eq!(grants.level(), Level::Admin);
                    assert_eq!(grants.operations().len(), 1);
                    protected::exercise(&mut state)?;
                } else {
                    assert_eq!(grants.level(), Level::User);
                    assert!(grants.allows("streaming.worker", 1, "state"));
                    protected::denied(&mut state)?;
                    let input = call(&mut state, "get", json!({"key":"challenge"}))?;
                    let task = parse(&serde_json::from_value::<Vec<u8>>(input).unwrap());
                    let result = if grants.allows("example.channels", 1, "exchange") {
                        use streaming_host_sdk::{interfaces::Method, outcome::Decision};
                        let method =
                            Method::<Value, Value>::new("example.channels", 1, 0, "exchange");
                        let report = method
                            .call_reported(&worker::WorkerState::stdio(), &task)
                            .unwrap();
                        assert_eq!(report.decision, Decision::fulfilled());
                        report.result.unwrap()
                    } else {
                        network::exercise(&task)?
                    };
                    call(
                        &mut state,
                        "put",
                        json!({"key":"receipt","value":bytes(result)}),
                    )?;
                }
                Ok(bytes(
                    json!({"result":true,"decision":{"disposition":"Fulfilled"}}),
                ))
            }
            "worker.work.proof" => {
                assert_eq!(data, b"ping");
                assert_eq!(parse(&service("worker.cancelled", b"")?), false);
                tx.try_send(()).unwrap();
                Ok(vec![])
            }
            "worker.cleanup" => {
                assert_eq!(parse(data), "channels");
                *seen.lock().unwrap() = true;
                Ok(bytes(Value::Null))
            }
            _ => panic!("unexpected callback"),
        },
    )?;
    assert_eq!(parse(&endpoint.call("worker.run", b"")?)["result"], true);
    assert!(*cleanup.lock().unwrap());
    assert!(endpoint.call("worker.run", b"").is_err());
    assert!(service("worker.cancelled", b"").is_err());
    endpoint.close()
}

fn provider() -> Result<()> {
    let mut routes =
        Endpoint::open_with(
            "interfaces",
            br#"{"lifecycle":true}"#,
            |name, data| match name {
                "worker.initialize" => {
                    assert_eq!(parse(&service("worker.cancelled", b"")?), false);
                    Ok(bytes(Value::Null))
                }
                "provider.call" => {
                    let request = parse(data);
                    assert_eq!(request["operation"], "exchange");
                    let reply = network::exercise(&request["input"])?;
                    Ok(bytes(
                        json!({"result":{"Ok":reply},"decision":{"disposition":"Fulfilled"}}),
                    ))
                }
                "worker.cleanup" => Ok(bytes(Value::Null)),
                _ => panic!("unexpected provider callback"),
            },
        )?;
    call(
        &mut routes,
        "provider.serve",
        json!({
            "id":"example.channels","major":1,"minor":0,"operations":["exchange"]
        }),
    )?;
    routes.close()
}

fn main() -> Result<()> {
    let grants = EffectiveGrants::from_env().unwrap().unwrap();
    assert!(grants.revision() >= 2);
    if enabled(streaming::SCOPED_NETWORK_ENV) {
        assert_eq!(grants.level(), Level::User);
        assert!(!grants.allows("streaming.worker", 1, "network"));
        provider()
    } else {
        one_shot(grants)
    }
}
