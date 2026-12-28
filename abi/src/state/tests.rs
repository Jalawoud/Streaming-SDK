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

#[cfg(feature = "host-managers")]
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

#[test]
fn peer_reader_queries_existing_snapshots_and_compiles_only_valid_grants() -> Result<()> {
    let reader = Peer::new(|method, input| {
        assert_eq!(method, "settings.read");
        assert_eq!(input, b"null");
        json(json!({"revision":19,"values":{"volume":12,"enabled":true}}))
    });
    let mut sdk = open(br#"{"channel":"reader"}"#, Some(reader))?;
    let s = &mut *sdk;
    let snapshot = run(s, "settings.snapshot", json!({}))?;
    assert_eq!(
        run(
            s,
            "settings.get",
            json!({"snapshot":snapshot,"key":"enabled"})
        )?,
        true
    );
    assert!(
        run(
            s,
            "settings.get",
            json!({"snapshot":snapshot,"key":"unknown"})
        )
        .is_err()
    );
    assert_eq!(
        run(s, "settings.decode", snapshot.clone())?,
        snapshot["values"]
    );
    let level = peer::Setting::<i64>::new("example.audio", 1, "volume").grant();
    let grant = run(
        s,
        "settings.peer_grant",
        json!({"interface":"example.audio","major":1,"key":"volume"}),
    )?;
    assert_eq!(grant, json!(level));
    assert_eq!(
        run(s, "settings.peer_field", grant["operation"].clone())?,
        "volume"
    );
    assert_eq!(
        run(s, "settings.peer_field", json!("other.namespace"))?,
        Value::Null
    );
    assert_eq!(run(s, "settings.peer_default", json!("allow"))?, true);
    assert_eq!(run(s, "settings.peer_default", json!("admin_only"))?, false);
    for invalid in [
        json!({"interface":"example.audio","major":1,"key":"constructor"}),
        json!({"interface":"example.audio","major":0,"key":"volume"}),
    ] {
        assert!(run(s, "settings.peer_grant", invalid).is_err());
    }
    assert!(run(s, "validate_key", json!({"key":""})).is_err());
    assert_eq!(
        run(s, "validate_key", json!({"key":"","prefix":true}))?,
        Value::Null
    );
    let mut worker = open(br#"{"channel":"stdio"}"#, None)?;
    assert_eq!(
        run(
            &mut *worker,
            "worker.supports_reported_invocation",
            json!({})
        )?,
        WorkerState::stdio().supports_reported_invocation()
    );
    Ok(())
}

#[test]
fn custom_transport_roundtrips_sdk_frames_through_broker() -> Result<()> {
    let peer = Peer::new(|method, frame| {
        assert_eq!(method, "connection.exchange");
        let broker = Peer::new(|event, data| {
            let req: Value = parse(data)?;
            match event {
                "broker.active" => json(true),
                "broker.allows" => json(
                    req.get("worker")
                        .is_some_and(|op| op == "file.read.audio" || op == "file.write.audio")
                        || (req["invoke"]["id"] == "example.audio"
                            && req["operation"] == "streaming.settings.set.volume"),
                ),
                "broker.alias.read" => json(json!({"Ok":[0,255,123]})),
                "broker.alias.write" => {
                    assert_eq!(req["name"], "audio");
                    assert_eq!(req["data"], json!([1, 2, 3]));
                    json(json!({"Ok":null}))
                }
                "broker.invoke" => {
                    let change: Value = serde_json::from_str(req["input"].as_str().unwrap())?;
                    let answer = if change == "revision" {
                        json!({"revision":7})
                    } else {
                        assert_eq!(change, json!({"set":{"revision":7,"value":12}}));
                        json!("conflict")
                    };
                    json(json!({"Ok":answer.to_string()}))
                }
                _ => panic!("unexpected {event}"),
            }
        });
        open(br#"{"channel":"broker"}"#, Some(broker))?.call("broker.dispatch", frame)
    });
    let mut sdk = open(br#"{"channel":"connection"}"#, Some(peer))?;
    let s = &mut *sdk;
    assert!(run(s, "alias.read", json!({"name":"video"})).is_err());
    assert_eq!(
        run(s, "alias.read", json!({"name":"audio"}))?,
        json!([0, 255, 123])
    );
    assert_eq!(
        run(s, "alias.write", json!({"name":"audio","data":[1,2,3]}))?,
        Value::Null
    );
    assert!(run(s, "secret.get", json!({"key":"forbidden"})).is_err());
    let mut edit =
        json!({"interface":"example.audio","major":1,"key":"volume","change":"revision"});
    assert_eq!(
        run(s, "settings.peer", edit.clone())?,
        json!({"revision":7})
    );
    edit["change"] = json!({"set":{"revision":7,"value":12}});
    assert_eq!(run(s, "settings.peer", edit)?, json!("conflict"));
    Ok(())
}

#[test]
fn invalid_transport_frame_retires_channel_even_when_diagnostic_drops() -> Result<()> {
    use std::sync::Mutex;
    let events = Arc::new(Mutex::new(Vec::new()));
    let seen = events.clone();
    let peer = Peer::new(move |method, _| {
        seen.lock().unwrap().push(method.to_owned());
        match method {
            "connection.exchange" => Ok(vec![0, 0, 0, 1, 1, 2]),
            "connection.diagnostic" => Err(Error::failed("diagnostic dropped")),
            _ => panic!("unexpected {method}"),
        }
    });
    let mut sdk = open(
        br#"{"channel":"connection","diagnostics":true}"#,
        Some(peer),
    )?;
    for _ in 0..2 {
        assert!(
            run(&mut *sdk, "get", json!({"key":"level"}))
                .unwrap_err()
                .message
                .contains("Unavailable")
        );
    }
    assert_eq!(
        *events.lock().unwrap(),
        ["connection.exchange", "connection.diagnostic"]
    );
    Ok(())
}

#[cfg(feature = "host-managers")]
#[test]
fn config_callback_observes_current_value_and_preserves_conflicting_edits() -> Result<()> {
    let peer = Peer::new(|method, input| {
        assert_eq!(method, "config.transform");
        let previous: Value = parse(input)?;
        json(previous.as_u64().unwrap_or_default() + 1)
    });
    let mut sdk = open(br#"{"channel":"builtin","id":"prefs"}"#, Some(peer))?;
    let s = &mut *sdk;
    run(s, "config.bind", json!({"key":"x"}))?;
    assert_eq!(
        run(s, "config.edit", json!({"revision":0}))?,
        json!({"revision":1,"value":1})
    );
    assert!(run(s, "config.edit", json!({"revision":0})).is_err());
    let checks = json!([{"key":"y","expected":null}]);
    run(s, "put", json!({"key":"y","value":[1]}))?;
    assert!(run(s, "config.edit", json!({"revision":1,"checks":checks})).is_err());
    assert_eq!(run(s, "config.snapshot", json!({}))?["value"], 1);
    run(s, "delete", json!({"key":"y"}))?;
    assert_eq!(
        run(s, "config.edit", json!({"revision":1,"checks":checks}))?,
        json!({"revision":2,"value":2})
    );
    Ok(())
}

#[test]
fn worker_exposes_only_live_scope_and_defers_cleanup() -> Result<()> {
    use host::{lifecycle::ProviderScope, logging::Logger};
    use std::sync::atomic::{AtomicBool, Ordering};
    let done = Arc::new(AtomicBool::new(false));
    let cleanup = done.clone();
    let peer = Peer::new(move |method, input| match method {
        "worker.run" => {
            assert_eq!(service("worker.cancelled", b"")?, b"false");
            service("worker.reserve", br#"{"after_release":"state.test.one"}"#)?;
            service("worker.defer_cleanup", br#""state.test.one""#)?;
            assert!(service("worker.defer_cleanup", br#""../bad""#).is_err());
            assert!(service("worker.send.unknown", b"msg").is_err());
            service("worker.spawn_helper", br#"{"name":"jobs","capacity":1}"#)?;
            assert!(service("worker.spawn_helper", br#"{"name":"jobs","capacity":1}"#).is_err());
            assert_eq!(input, b"begin");
            json(json!({"result":true,"decision":{"disposition":"Fulfilled"}}))
        }
        "worker.cleanup" => {
            assert_eq!(input, br#""state.test.one""#);
            assert!(service("worker.cancelled", b"").is_err());
            cleanup.store(true, Ordering::SeqCst);
            json(())
        }
        _ => panic!("unexpected event {method}"),
    });
    let scope = ProviderScope::new(Logger::new(|_| Ok(())));
    scope.started();
    let response = context::run(&peer, b"begin", &scope.context())?;
    assert!(service("worker.cancelled", b"").is_err());
    assert!(!done.load(Ordering::SeqCst));
    drop(scope);
    assert!(done.load(Ordering::SeqCst));
    let mut broker = open(br#"{"channel":"broker","governed":true}"#, Some(peer))?;
    assert_eq!(broker.call("broker.check_completion", &response)?, b"true");
    assert!(
        broker
            .call(
                "broker.check_completion",
                br#"{"result":false,"decision":{"disposition":"Fulfilled"}}"#
            )
            .is_err()
    );
    Ok(())
}

#[cfg(feature = "host-managers")]
#[test]
fn host_supplies_one_scoped_database_or_manager_without_reexport() -> Result<()> {
    use streaming_host_plugins::{Database, Manager};
    let db = Database::in_memory().map_err(Error::failed)?;
    let manager = Manager::new(db.clone());
    let database = Shared::new(db);
    let config = br#"{"channel":"builtin","id":"audio"}"#;
    let mut records = with_shared(std::slice::from_ref(&database), || open(config, None))?;
    assert!(records.share("database").is_err());
    run(&mut *records, "put", json!({"key":"saved","value":[10]}))?;
    let registered = Shared::new(manager.clone());
    let mut linked = with_shared(std::slice::from_ref(&registered), || open(config, None))?;
    assert_eq!(
        run(&mut *linked, "get", json!({"key":"saved"}))?,
        json!([10])
    );
    let schema = run(&mut *linked, "settings.from_fields", form())?;
    let field = schema["fields"][0].clone();
    assert_eq!(run(&mut *linked, "settings.default", field.clone())?, 1);
    assert_eq!(
        run(
            &mut *linked,
            "settings.accepts",
            json!({"field":field,"value":4})
        )?,
        false
    );
    run(&mut *linked, "settings.register", json!({"schema":schema}))?;
    let settings = manager.snapshot("audio").map_err(Error::failed)?;
    assert_eq!(settings.values["level"], 1);
    assert!(
        with_shared(std::slice::from_ref(&database), || open(
            br#"{"channel":"builtin","id":"audio","database":"/not-opened"}"#,
            None
        ))
        .is_err()
    );
    assert!(with_shared(&[database, registered], || open(config, None)).is_err());
    Ok(())
}

#[test]
fn callback_error_tags_preserve_failures_without_reserving_json_keys() -> Result<()> {
    let callback = Peer::new(|method, _| match method {
        "settings.read" => json(json!({"Err":"UnknownPlugin"})),
        "config.transform" => json(json!({"Ok":null})),
        "json.transform" => json(json!({"Err":"Conflict"})),
        _ => panic!("unexpected callback"),
    });
    let mut sdk = open(br#"{"channel":"reader"}"#, Some(callback.clone()))?;
    assert!(
        sdk.call("settings.snapshot", b"")
            .unwrap_err()
            .message
            .contains("UnknownPlugin")
    );
    assert_eq!(
        transform(&callback, "json.transform", &Value::Null, false),
        Ok(json!({"Err":"Conflict"}))
    );
    assert_eq!(
        transform(&callback, "json.transform", &Value::Null, true),
        Err(StateError::Conflict)
    );
    assert_eq!(
        transform(&callback, "config.transform", &Value::Null, true),
        Ok(Value::Null)
    );
    Ok(())
}

#[cfg(feature = "host-managers")]
#[test]
fn protected_store_requires_live_capability_and_explicit_host_opt_in() -> Result<()> {
    let config = br#"{"channel":"protected","local_operator":true}"#;
    assert!(open(config, None).is_err());
    let peer = Peer::new(|method, frame| {
        assert_eq!(method, "connection.exchange");
        let broker = Peer::new(|event, data| {
            let req: Value = parse(data)?;
            match event {
                "broker.active" => json(true),
                "broker.allows" => json(req == json!({"worker":"protected"})),
                "broker.secret.get" => json(json!({"Ok":[1,2,3]})),
                "broker.secret.exchange" => {
                    assert_eq!(req, json!({"key":"test","expected":[1,2,3],"value":null}));
                    json(json!({"Ok":null}))
                }
                _ => panic!("unexpected {event}"),
            }
        });
        open(br#"{"channel":"broker"}"#, Some(broker))?.call("broker.dispatch", frame)
    });
    let scoped: Arc<dyn ProtectedStateStore> = Arc::new(connection::open(peer, false));
    let owner = Shared::new(scoped);
    assert!(
        with_shared(std::slice::from_ref(&owner), || open(
            br#"{"channel":"protected","local_operator":false}"#,
            None
        ))
        .is_err()
    );
    let mut endpoint = with_shared(&[owner], || open(config, None))?;
    let key = json!({"key":"test"});
    assert!(run(&mut *endpoint, "get", key.clone()).is_err());
    assert!(endpoint.share("protected_core").is_err());
    assert_eq!(run(&mut *endpoint, "secret.get", key)?, json!([1, 2, 3]));
    assert_eq!(
        run(
            &mut *endpoint,
            "secret.exchange",
            json!({"key":"test","expected":[1,2,3],"value":null})
        )?,
        Value::Null
    );
    Ok(())
}

#[test]
fn invalid_keychain_application_is_rejected_before_storage_access() {
    assert!(open(br#"{"channel":"keychain","id":"../invalid"}"#, None).is_err());
    #[cfg(not(all(target_os = "macos", feature = "host-managers")))]
    assert!(
        open(
            br#"{"channel":"keychain","id":"org.example.standalone-host"}"#,
            None
        )
        .is_err()
    );
}
