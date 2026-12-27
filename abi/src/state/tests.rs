use super::*;

fn run(endpoint: &mut dyn Endpoint, method: &str, request: Value) -> Result<Value> {
    parse(&endpoint.call(method, &json(request)?)?)
}

#[test]
fn scratch_is_scoped_and_never_uses_worker_or_host_paths() -> Result<()> {
    let mut first = open(b"{}", None)?;
    let mut second = open(b"{}", None)?;
    let read = json!({"area":"temporary","name":"x"});
    let write = json!({"area":"temporary","name":"x","data":[0,255,42]});
    assert_eq!(run(&mut *first, "files.write", write)?, Value::Null);
    assert_eq!(
        run(&mut *first, "files.read", read.clone())?,
        json!([0, 255, 42])
    );
    assert_eq!(run(&mut *second, "files.read", read.clone())?, Value::Null);
    assert_eq!(
        run(&mut *first, "files.list", json!({"area":"temporary"}))?,
        json!(["x"])
    );
    let bad = run(
        &mut *first,
        "files.read",
        json!({"area":"temporary","name":"../x"}),
    )
    .unwrap_err();
    assert_eq!(bad.code, 1);
    run(&mut *first, "files.remove", read.clone())?;
    assert_eq!(run(&mut *first, "files.read", read)?, Value::Null);
    let unavailable = run(&mut *first, "get", json!({"key":"x"})).unwrap_err();
    assert_eq!(unavailable.code, 2);
    let protected = run(
        &mut *first,
        "secret.exchange",
        json!({"key":"x","expected":[1]}),
    )
    .unwrap_err();
    assert_eq!(protected.code, 1);
    let no_grant = run(
        &mut *first,
        "secret.exchange",
        json!({"key":"x","expected":[1],"value":null}),
    )
    .unwrap_err();
    assert_eq!(no_grant.code, 2);
    Ok(())
}

fn form() -> Value {
    json!({"title":"Video","fields":[{"key":"level","kind":"integer","label":"Level","default":1,"min":0,"max":3}]})
}

#[test]
fn settings_validate_before_publication() -> Result<()> {
    let mut local = open(b"{}", None)?;
    let schema = run(&mut *local, "settings.from_fields", form())?;
    let values = run(
        &mut *local,
        "settings.effective",
        json!({"schema":schema,"values":{}}),
    )?;
    assert_eq!(values, json!({"level":1}));
    let edits = json!({"schema":schema,"values":{"level":4}});
    assert_eq!(
        run(&mut *local, "settings.validate_edits", edits)
            .unwrap_err()
            .code,
        1
    );
    let registration = json!({"schema":schema,"peer_edits":"deny"});
    assert_eq!(
        run(&mut *local, "settings.register", registration)
            .unwrap_err()
            .code,
        2
    );
    Ok(())
}

#[cfg(feature = "managers")]
#[test]
fn durable_store_honors_transactions_isolation_and_snapshot_revision() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("state.sqlite");
    let config = json(json!({"channel":"builtin","id":"demo","database":db,
        "initialize":[{"key":"count","value":[49]}]}))?;
    let peer = Peer::new(|method, input| {
        assert_eq!(method, "json.transform");
        let previous: Value = parse(input)?;
        assert_eq!(previous, json!({"present":true,"value":1}));
        json(2)
    });
    let mut instance = open(&config, Some(peer))?;
    let sdk = &mut *instance;
    let key = json!({"key":"count"});
    assert_eq!(run(sdk, "json.update", key.clone())?, json!(2));
    let stale =
        json!({"checks":[{"key":"count","expected":[49]}],"changes":[{"Delete":{"key":"count"}}]});
    let error = run(sdk, "apply", stale).unwrap_err();
    assert!(error.message.contains("Conflict"));
    run(
        sdk,
        "files.write",
        json!({"area":"data","name":"view/x","data":[40,50]}),
    )?;
    assert_eq!(run(sdk, "files.list", json!({"area":"cache"}))?, json!([]));
    let schema = run(sdk, "settings.from_fields", form())?;
    run(
        sdk,
        "settings.register",
        json!({"schema":schema,"peer_edits":"deny"}),
    )?;
    assert_eq!(
        run(sdk, "settings.snapshot", json!({}))?["values"],
        json!({"level":1})
    );
    let bind = json!({"key":"prefs"});
    run(sdk, "config.bind", bind.clone())?;
    assert_eq!(run(sdk, "config.changed", json!({}))?, json!(false));
    let edit = json!({"revision":0,"value":{"name":"Video"}});
    assert_eq!(run(sdk, "config.update", edit.clone())?["revision"], 1);
    assert!(
        run(sdk, "config.update", edit)
            .unwrap_err()
            .message
            .contains("Conflict")
    );
    assert_eq!(run(sdk, "config.changed", json!({}))?, json!(true));
    assert_eq!(run(sdk, "config.changed", json!({}))?, json!(false));
    drop(instance);
    let mut restored = open(&config, None)?;
    assert_eq!(run(&mut *restored, "get", key.clone())?, json!([50]));
    run(&mut *restored, "config.bind", bind)?;
    assert_eq!(
        run(&mut *restored, "config.snapshot", json!({}))?["value"],
        json!({"name":"Video"})
    );
    assert_eq!(
        run(
            &mut *restored,
            "files.read",
            json!({"area":"data","name":"view/x"})
        )?,
        json!([40, 50])
    );
    let other = json(json!({"channel":"builtin","id":"other","database":db}))?;
    let mut isolated = open(&other, None)?;
    assert_eq!(run(&mut *isolated, "get", key)?, Value::Null);
    Ok(())
}

#[test]
fn broker_rechecks_live_grants_and_retires_on_protocol_failure() -> Result<()> {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    fn frame(request: Value) -> Result<Vec<u8>> {
        let bytes = json(request)?;
        let mut frame = (bytes.len() as u32).to_be_bytes().to_vec();
        frame.extend(bytes);
        Ok(frame)
    }
    let allowed = Arc::new(AtomicBool::new(true));
    let calls = Arc::new(AtomicUsize::new(0));
    let grant = allowed.clone();
    let reads = calls.clone();
    let peer = Peer::new(move |name, input| {
        let payload: Value = parse(input)?;
        match name {
            "broker.active" => json(true),
            "broker.allows" => {
                json(payload == json!({"worker":"state"}) && grant.load(Ordering::SeqCst))
            }
            "broker.get" => {
                assert_eq!(payload, json!({"key":"x"}));
                reads.fetch_add(1, Ordering::SeqCst);
                json(json!({"Ok":[12,34]}))
            }
            _ => panic!("unexpected callback {name}"),
        }
    });
    let mut sdk = open(br#"{"channel":"broker"}"#, Some(peer))?;
    let get = frame(json!({"Get":{"key":"x"}}))?;
    let call = |sdk: &mut dyn Endpoint, frame: &[u8]| -> Result<Value> {
        let reply = sdk.call("broker.dispatch", frame)?;
        assert_eq!(
            u32::from_be_bytes(reply[..4].try_into().unwrap()) as usize,
            reply.len() - 4
        );
        parse(&reply[4..])
    };
    assert_eq!(call(&mut *sdk, &get)?, json!({"Ok":{"Value":[12,34]}}));
    let secret = frame(json!({"SecretGet":{"key":"x"}}))?;
    assert_eq!(call(&mut *sdk, &secret)?, json!({"Err":"Unavailable"}));
    allowed.store(false, Ordering::SeqCst);
    assert_eq!(call(&mut *sdk, &get)?, json!({"Err":"Unavailable"}));
    allowed.store(true, Ordering::SeqCst);
    assert_eq!(call(&mut *sdk, &get)?, json!({"Ok":{"Value":[12,34]}}));
    assert!(call(&mut *sdk, &get[..3]).is_err());
    assert!(call(&mut *sdk, &get).is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    Ok(())
}

#[test]
fn worker_channel_cannot_select_a_database() {
    assert!(open(br#"{"channel":"stdio","database":"unavailable"}"#, None).is_err());
    assert!(open(br#"{"channel":"broker"}"#, None).is_err());
    assert!(open(b"{ }", None).is_ok());
}

#[test]
fn governed_connection_accepts_one_completion_only() -> Result<()> {
    let peer = Peer::new(|method, _| {
        assert_eq!(method, "broker.active");
        json(true)
    });
    let mut handle = open(br#"{"channel":"broker","governed":true}"#, Some(peer))?;
    let completion = json!({"result":true,"decision":{"disposition":"Fulfilled"}});
    let payload = json(json!({"V2":{"Completed":completion}}))?;
    let mut frame = (payload.len() as u32).to_be_bytes().to_vec();
    frame.extend(payload);
    let output: Value = parse(&handle.call("broker.dispatch", &frame)?)?;
    assert_eq!(output["completion"], completion);
    let reply: Vec<u8> = serde_json::from_value(output["reply"].clone())?;
    assert_eq!(parse::<Value>(&reply[4..])?, json!({"Ok":"Done"}));
    assert!(handle.call("broker.dispatch", &frame).is_err());
    Ok(())
}
