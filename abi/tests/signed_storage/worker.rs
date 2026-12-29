//! Independent ABI implementation of the signed_settings test contract.
//! Only the SDK supervisor has the database, signing key and operator controls.
use serde_json::{Value, json};
use std::env::var_os;
use streaming_abi as _;
use streaming_host_sdk::privileges::{EffectiveGrants, Level};
use streaming_sdk::{Endpoint, Result};

mod relay;

const API: &str = "example.signed.settings";
const STDIO: &[u8] = br#"{"channel":"stdio"}"#;
const PRIVATE: &[u8] = br#"{"channel":"private"}"#;

fn encode(v: Value) -> Vec<u8> {
    serde_json::to_vec(&v).unwrap()
}

fn decode(v: &[u8]) -> Value {
    serde_json::from_slice(v).unwrap()
}

fn call(ep: &mut Endpoint, method: &str, value: Value) -> Result<Value> {
    ep.call(method, &encode(value)).map(|data| decode(&data))
}

fn schema() -> Value {
    json!({"title":"Controller","fields":[
        {"key":"level","kind":"integer","default":35,"min":0,"max":100,"label":"Level"},
        {"key":"locked","kind":"boolean","default":true,"label":"Locked"}
    ],"components":[{"kind":"field","key":"level"},{"kind":"field","key":"locked"}]})
}

fn records(channel: &'static [u8], role: u8) -> Result<u64> {
    let mut store = Endpoint::open_with("state", channel, |method, input| {
        assert_eq!(method, "json.transform");
        let previous = decode(input);
        let n = previous["value"].as_u64().unwrap_or(0);
        assert_eq!(previous["present"], n > 0);
        Ok(encode(json!(n + 1)))
    })?;
    let launch = call(
        &mut store,
        "json.update",
        json!({"key":"launches","retries":1}),
    )?
    .as_u64()
    .unwrap();
    let key = json!({"key":"profile/draft"});
    let before = call(&mut store, "get", json!({"key":"profile/committed"}))?;
    assert_eq!(
        before,
        if launch == 1 {
            Value::Null
        } else {
            json!([role])
        }
    );
    call(
        &mut store,
        "put",
        json!({"key":"profile/draft","value":[0,255]}),
    )?;
    let mut batch = json!({
        "checks":[{"key":"profile/draft","expected":null}],
        "changes":[{"Put":{"key":"profile/committed","value":[role]}},{"Delete":key}]
    });
    assert_eq!(
        call(&mut store, "apply", batch.clone())
            .unwrap_err()
            .message,
        "module state: Conflict"
    );
    assert_eq!(call(&mut store, "get", key)?, json!([0, 255]));
    assert_eq!(
        call(&mut store, "get", json!({"key":"profile/committed"}))?,
        before
    );
    batch["checks"][0]["expected"] = json!([0, 255]);
    call(&mut store, "apply", batch)?;
    assert_eq!(
        call(&mut store, "list", json!({"prefix":"Profile/"}))?,
        json!([])
    );
    assert_eq!(
        call(&mut store, "list", json!({"prefix":"profile/"}))?,
        json!(["profile/committed"])
    );
    call(&mut store, "json.put", json!({"key":"sample","value":null}))?;
    let sample = json!({"key":"sample"});
    assert_eq!(
        call(&mut store, "json.get", sample.clone())?,
        json!({"present":true,"value":null})
    );
    call(&mut store, "delete", sample.clone())?;
    assert_eq!(
        call(&mut store, "json.get", sample)?,
        json!({"present":false,"value":null})
    );
    store.close()?;
    Ok(launch)
}

fn provider(grants: EffectiveGrants) -> Result<()> {
    let launches = records(PRIVATE, 1)?;
    let scoped = grants.allows("streaming.catalog", 1, "list");
    assert_eq!(scoped, launches > 1);
    assert_eq!(var_os("STREAMING_SCOPED_CALLS").is_some(), scoped);
    assert!(var_os("STREAMING_PRIVATE_RPC").is_some());
    #[cfg(windows)]
    for key in ["STREAMING_WORKER_READ", "STREAMING_WORKER_WRITE"] {
        assert!(var_os(key).is_some());
    }
    relay::verify(grants, launches == 1)?;
    let mut server = Endpoint::open_with("interfaces", b"{}", move |name, data| {
        assert_eq!(name, "provider.call");
        let input = decode(data);
        assert_eq!(input["caller"], "builtin:fixture");
        let output = match input["operation"].as_str().unwrap() {
            "read" => {
                if scoped {
                    let mut outbound = Endpoint::open("interfaces", PRIVATE)?;
                    let catalog = call(&mut outbound, "catalog.list", Value::Null)?;
                    assert_eq!(catalog["Ok"][0]["operations"], json!(["list"]));
                    outbound.close()?;
                }
                let mut reader =
                    Endpoint::open_with("state", br#"{"channel":"reader"}"#, |op, _| {
                        assert_eq!(op, "settings.read");
                        let mut owner = Endpoint::open("state", PRIVATE)?;
                        let reply = owner.call("settings.snapshot", b"")?;
                        owner.close()?;
                        Ok(reply)
                    })?;
                let snapshot = decode(&reader.call("settings.snapshot", b"")?);
                let fields = call(&mut reader, "settings.decode", snapshot.clone())?;
                let level = call(
                    &mut reader,
                    "settings.get",
                    json!({"snapshot":snapshot,"key":"level"}),
                )?;
                assert_eq!(fields["level"], level);
                reader.close()?;
                json!({"caller":input["caller"],"launches":launches,"revision":snapshot["revision"],
                    "level":level,"locked":fields["locked"]})
            }
            "declare" => {
                let mut owner = Endpoint::open("state", PRIVATE)?;
                call(
                    &mut owner,
                    "settings.register",
                    json!({"schema":schema(),"peer_edits":input["input"]}),
                )?;
                owner.close()?;
                Value::Null
            }
            _ => unreachable!(),
        };
        Ok(encode(
            json!({"result":{"Ok":output},"decision":{"disposition":"Fulfilled"}}),
        ))
    })?;
    server.call("provider.serve",&encode(json!({
        "id":API,"major":1,"minor":0,"operations":["read","declare"],"client_crate":"example-settings"
    })))?;
    server.close()
}

fn editor(grants: &EffectiveGrants) -> Result<()> {
    let mut service = Endpoint::open("state", STDIO)?;
    let registration = json!({"schema":schema(),"peer_edits":"deny"});
    if grants.allows("streaming.worker", 1, "state") {
        assert!(var_os("STREAMING_STDIO_SETTINGS").is_some());
        records(STDIO, 2)?;
        call(&mut service, "settings.register", registration)?;
        let actual = decode(&service.call("settings.snapshot", b"")?);
        assert_eq!(actual["values"]["level"], 35);
    } else {
        assert_eq!(
            call(&mut service, "get", json!({"key":"profile/committed"}))
                .unwrap_err()
                .message,
            "module state: Unavailable"
        );
        assert_eq!(
            call(
                &mut service,
                "put",
                json!({"key":"profile/committed","value":[3]})
            )
            .unwrap_err()
            .message,
            "module state: Unavailable"
        );
        assert_eq!(
            call(&mut service, "settings.register", registration)
                .unwrap_err()
                .message,
            "plugin settings: Unavailable"
        );
        assert_eq!(
            service.call("settings.snapshot", b"").unwrap_err().message,
            "plugin settings: Unavailable"
        );
    }
    let mut edit = |key: &str, change: Value| {
        call(
            &mut service,
            "settings.peer",
            json!({
                "interface":API,"major":1,"key":key,"change":change
            }),
        )
    };
    let set = |revision: u64, value: Value| json!({"set":{"revision":revision,"value":value}});
    for change in [json!("revision"), set(0, json!(false))] {
        assert_eq!(
            edit("locked", change).unwrap_err().message,
            "plugin interface: Denied"
        );
    }
    match edit("level", json!("revision")) {
        Err(error) => {
            assert_eq!(error.message, "plugin interface: Denied");
            assert_eq!(
                edit("level", set(0, json!(85))).unwrap_err().message,
                "plugin interface: Denied"
            );
        }
        Ok(frame) => {
            assert!(grants.allows(API, 1, "streaming.settings.set.level"));
            let revision = frame["revision"].as_u64().unwrap();
            assert_eq!(
                edit("level", set(revision, json!(101)))
                    .unwrap_err()
                    .message,
                "plugin interface: InvalidPayload"
            );
            assert_eq!(edit("level", json!("revision"))?, frame);
            let fresh = edit("level", set(revision, json!(72)))?;
            assert!(fresh["revision"].as_u64().unwrap() > revision);
            assert_eq!(edit("level", set(revision, json!(19)))?, "conflict");
            assert_eq!(edit("level", json!("revision"))?, fresh);
        }
    }
    service.close()
}

fn main() -> Result<()> {
    let grants = EffectiveGrants::from_env().unwrap().unwrap();
    assert_eq!(grants.level(), Level::User);
    if var_os("STREAMING_WORKER_COMPLETION").is_none() {
        return provider(grants);
    }
    let mut run = Endpoint::open_with("state", br#"{"channel":"worker"}"#, move |name, _| {
        assert_eq!(name, "worker.run");
        editor(&grants)?;
        Ok(encode(
            json!({"result":true,"decision":{"disposition":"Fulfilled"}}),
        ))
    })?;
    assert_eq!(decode(&run.call("worker.run", b"")?)["result"], true);
    run.close()
}
