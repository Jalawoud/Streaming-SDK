//! Signed file alias consumer. The worker receives names and bounded bytes,
//! never the selected paths. Even a local relay must go through the host's
//! private channel for every successful file operation.
use serde_json::{Value, json};
use streaming_abi as _;
use streaming_host_sdk::privileges::{EffectiveGrants, Level};
use streaming_sdk::{Endpoint, Result};

fn encode(value: Value) -> Vec<u8> {
    serde_json::to_vec(&value).unwrap()
}

fn decode(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap()
}

fn alias(method: &str, input: Value) -> Result<Value> {
    let mut host = Endpoint::open("state", br#"{"channel":"private"}"#)?;
    let result = host.call(method, &encode(input));
    host.close()?;
    result.map(|bytes| decode(&bytes))
}

fn dispatch(relay: &mut Endpoint, request: Value) -> Result<Value> {
    let body = encode(request);
    let header = u32::try_from(body.len()).unwrap().to_be_bytes();
    let request = [header.as_slice(), &body].concat();
    let response = relay.call("broker.dispatch", &request)?;
    let (header, body) = response.split_at(4);
    assert_eq!(header, u32::try_from(body.len()).unwrap().to_be_bytes());
    Ok(decode(body))
}

fn verify(grants: &EffectiveGrants) -> Result<()> {
    let read = grants.allows("streaming.worker", 1, "file.read.input");
    let write = grants.allows("streaming.worker", 1, "file.write.output");
    assert_eq!(
        grants.operations().len(),
        usize::from(read) + usize::from(write)
    );
    // Exercise denial by the actual owner independently of the relay's grants.
    let denied = |method, input| {
        assert_eq!(
            alias(method, input).unwrap_err().message,
            "module state: Unavailable"
        );
    };
    denied("alias.read", json!({"name":"output"}));
    denied("alias.write", json!({"name":"input","data":[3]}));
    if !read {
        denied("alias.read", json!({"name":"input"}));
    }
    if !write {
        denied("alias.write", json!({"name":"output","data":[2]}));
    }

    let mut relay =
        Endpoint::open_with("state", br#"{"channel":"broker"}"#, move |method, data| {
            let mut input = decode(data);
            match method {
                "broker.active" => Ok(encode(json!(true))),
                "broker.allows" => Ok(encode(json!(match input["worker"].as_str() {
                    Some("file.read.input") => read,
                    Some("file.write.output") => write,
                    _ => false,
                }))),
                "broker.alias.read" | "broker.alias.write" => {
                    assert_eq!(
                        input.as_object_mut().unwrap().remove("call"),
                        Some(Value::Null)
                    );
                    let reply = alias(method.strip_prefix("broker.").unwrap(), input)?;
                    Ok(encode(json!({"Ok":reply})))
                }
                _ => unreachable!(),
            }
        })?;
    let response = dispatch(&mut relay, json!({"ReadFile":{"call":null,"name":"input"}}))?;
    let payload = if read {
        let mut bytes: Vec<u8> = serde_json::from_value(response["Ok"]["Value"].clone()).unwrap();
        assert_eq!(bytes.len(), 24);
        bytes.reverse();
        bytes
    } else {
        assert_eq!(response, json!({"Err":"Unavailable"}));
        b"write-only".to_vec()
    };
    let response = dispatch(
        &mut relay,
        json!({"WriteFile":{"call":null,"name":"output","data":payload}}),
    )?;
    assert_eq!(
        response,
        if write {
            json!({"Ok":"Done"})
        } else {
            json!({"Err":"Unavailable"})
        }
    );
    relay.close()
}

fn main() -> Result<()> {
    let grants = EffectiveGrants::from_env().unwrap().unwrap();
    assert_eq!(grants.level(), Level::User);
    let mut runner = Endpoint::open_with("state", br#"{"channel":"worker"}"#, move |name, _| {
        assert_eq!(name, "worker.run");
        verify(&grants)?;
        Ok(encode(
            json!({"result":true,"decision":{"disposition":"Fulfilled"}}),
        ))
    })?;
    assert_eq!(decode(&runner.call("worker.run", b"")?)["result"], true);
    runner.close()
}
