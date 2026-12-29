//! No platform credential files. The granted test uses one host-provisioned,
//! disposable vault and checks the public API, ABI and broker callbacks.
use super::{Endpoint, Result, Value, bytes, call, json, parse};
use streaming_host_sdk::state::{ProtectedStateStore, worker::WorkerState};

const KEY: &str = "fixture/synthetic";

pub(super) fn denied(state: &mut Endpoint) -> Result<()> {
    for (method, payload) in [
        ("secret.get", json!({"key":KEY})),
        (
            "secret.exchange",
            json!({"key":KEY,"expected":null,"value":[1]}),
        ),
    ] {
        let error = call(state, method, payload).unwrap_err();
        assert_eq!(error.message, "module state: Unavailable");
    }
    Ok(())
}

// Route the embedded broker's callbacks back through the real supervised
// state pipe. Nothing in this callback grants extra host privileges.
fn relay(method: &str, data: &[u8]) -> Result<Vec<u8>> {
    let state = WorkerState::stdio();
    match method {
        "broker.active" => Ok(bytes(json!(true))),
        "broker.allows" => Ok(bytes(json!(parse(data) == json!({"worker":"protected"})))),
        "broker.secret.get" => {
            assert_eq!(parse(data), json!({"key":KEY}));
            Ok(bytes(json!(state.get_secret(KEY))))
        }
        "broker.secret.exchange" => {
            assert_eq!(
                parse(data),
                json!({"key":KEY,"expected":[1,2],"value":[3,4]})
            );
            Ok(bytes(json!(state.compare_exchange_secret(
                KEY,
                Some(&[1, 2]),
                Some(&[3, 4])
            ))))
        }
        _ => panic!("unexpected state relay callback"),
    }
}

fn dispatch(broker: &mut Endpoint, request: Value) -> Result<Value> {
    let payload = bytes(request);
    let mut frame = (payload.len() as u32).to_be_bytes().to_vec();
    frame.extend_from_slice(&payload);
    let reply = broker.call("broker.dispatch", &frame)?;
    assert_eq!(
        u32::from_be_bytes(reply[..4].try_into().unwrap()) as usize,
        reply.len() - 4
    );
    Ok(parse(&reply[4..]))
}

pub(super) fn exercise(state: &mut Endpoint) -> Result<()> {
    let key = json!({"key":KEY});
    assert!(call(state, "get", key.clone()).is_err());
    assert_eq!(call(state, "secret.get", key.clone())?, json!([0, 255]));
    let change = json!({"key":KEY,"expected":[0,255],"value":[1,2]});
    assert!(call(state, "secret.exchange", change.clone())?.is_null());
    assert_eq!(
        call(state, "secret.exchange", change).unwrap_err().message,
        "module state: Conflict"
    );
    let mut broker = Endpoint::open_with("state", br#"{"channel":"broker"}"#, relay)?;
    assert_eq!(
        dispatch(&mut broker, json!({"SecretGet":key}))?,
        json!({"Ok":{"Value":[1,2]}})
    );
    let update = json!({"key":KEY,"expected":[1,2],"value":[3,4]});
    assert_eq!(
        dispatch(&mut broker, json!({"SecretExchange":update}))?,
        json!({"Ok":"Done"})
    );
    assert_eq!(call(state, "secret.get", key)?, json!([3, 4]));
    broker.close()
}
