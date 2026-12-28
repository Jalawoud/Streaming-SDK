use super::*;
use serde_json::Value;
#[cfg(feature = "host-managers")]
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[cfg(feature = "host-managers")]
#[test]
fn typed_operations_report_and_recover() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = json(json!({"kind":"host","database":dir.path().join("db")}))?;
    let closed = Arc::new(AtomicUsize::new(0));
    let stop = closed.clone();
    let peer = Peer::new(move |method, input| match method {
        "operation.video.open"
        | "operation.capture.open"
        | "operation.replace.open"
        | "operation.wrap.open" => Ok(vec![]),
        "operation.video.close"
        | "operation.capture.close"
        | "operation.replace.close"
        | "operation.wrap.close" => {
            stop.fetch_add(1, Ordering::Relaxed);
            Ok(vec![])
        }
        "operation.capture.owner" => Ok(vec![1, 127]),
        "operation.video.owner" => match input {
            [9] => Ok(vec![2]),
            [0] => Ok(vec![0]),
            _ => Ok([&[1][..], input].concat()),
        },
        "operation.replace.replace" => Ok(vec![1, 4]),
        "operation.wrap.after" => Ok([input, &[5]].concat()),
        _ => Err(Error::unsupported()),
    });
    let mut host = open(&config, Some(peer))?;
    let h = &mut *host;
    h.call("operation.register_capture",br#"{"id":"capture","title":"Capture","plugins":[{"id":"replace","title":"Override","replace":true},{"id":"wrap","title":"Decorate","after":true}]}"#)?;
    let session = br#"{"id":"capture","session":null}"#;
    h.call("operation.open", session)?;
    assert_eq!(h.call("operation.call", &[])?, [1, 127]);
    assert!(h.call("operation.call", &[7]).is_err());
    h.call("operation.close", &[])?;
    for (id, method, change) in [
        ("capture", "operation.select", json!({"provider":"replace"})),
        ("wrap", "set_enabled", json!({"enabled":true})),
    ] {
        let snapshot: Value = parse(&h.call("snapshot", &json(id)?)?)?;
        let mut edit = change;
        edit["id"] = json!(id);
        edit["revision"] = snapshot["revision"].clone();
        h.call(method, &json(edit)?)?;
    }
    h.call("operation.open", session)?;
    assert_eq!(h.call("operation.call", &[])?, [1, 4, 5]);
    h.call("operation.close", &[])?;
    h.call(
        "operation.register_video",
        br#"{"id":"video","title":"Encode","plugins":[]}"#,
    )?;
    h.call("operation.open", br#"{"id":"video","session":{}}"#)?;
    assert_eq!(h.call("operation.call", &[0])?, [0]);
    assert_eq!(h.call("operation.call", &[])?, [1]);
    assert!(h.call("operation.call", &[9]).is_err());
    let last: Value = parse(&h.call("operation.last", &[])?)?;
    assert_eq!(last["delivered"], false);
    assert!(last["decision"]["explanation"].is_object());
    assert_eq!(h.call("operation.call", &[7])?, [1, 7]);
    h.call("operation.close", &[])?;
    assert_eq!(closed.load(Ordering::Relaxed), 4);
    Ok(())
}

#[cfg(feature = "host-managers")]
#[test]
fn inventory_honors_permissions_and_clock() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut config = json!({"kind":"host","database":dir.path().join("db"),"inventory":{"distribution":{"version":"3.2.1"}},"https":true});
    assert!(open(&json(&config)?, None).is_err());
    config["https"] = json!(false);
    let mut h = open(&json(&config)?, None)?;
    let status: Value = parse(&h.call("updates.tick_at", b"1")?)?;
    assert_eq!(status["packages"][0]["installed"], "3.2.1");
    assert_eq!(status["packages"][0]["managed"], false);
    let stale = json(json!({"revision":status["revision"].as_u64().unwrap()+1,"mode":"off"}))?;
    assert!(
        h.call("updates.set_mode", &stale)
            .unwrap_err()
            .message
            .starts_with("conflict:")
    );
    let notices: Value = parse(&h.call("updates.notices", b"")?)?;
    assert_eq!(notices["available"], 0);
    assert!(
        h.call("updates.request", br#"{"action":"install","id":"missing"}"#)
            .is_err()
    );
    assert_eq!(h.call("database.driver_dependencies", b"")?, b"[]");
    Ok(())
}

#[cfg(feature = "client-managers")]
#[test]
fn preflight_requires_explicit_host_authorization() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = json(
        json!({"kind":"client","id":"org.example.viewer","version":"1.0.0","private_data":dir.path(),"bundled_plugins":dir.path()}),
    )?;
    let peer = Peer::new(|method, input| {
        assert_eq!(method, "managers.authorize_preflight");
        let request: Value = parse(input)?;
        assert_eq!(request["args"], json!(["plugins", "check-media"]));
        json(false)
    });
    let mut ep = open(&config, Some(peer))?;
    assert!(
        ep.call("run_preflight", br#"["plugins","check-media"]"#)
            .is_err()
    );
    assert_eq!(ep.call("run_command", br#"["unknown"]"#)?, b"false");
    let identity: Value = parse(&ep.call("identity", &[])?)?;
    assert_eq!(identity["id"], "org.example.viewer");
    assert!(ep.call("incident",br#"{"level":"warn","operation":"bad\nkey","message":"test","reason":"test","outcome":"test"}"#).is_err());
    Ok(())
}

#[cfg(feature = "host-managers")]
#[test]
fn shared_manager_preserves_registration_and_rejects_path_substitution() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = json(json!({"kind":"host","database":dir.path().join("db")}))?;
    let mut source = open(&config, None)?;
    source.call("operation.last", b"")?;
    source.call("register_builtin",br#"{"id":"linked.gain","schema":{"title":"Gain","fields":[{"key":"gain","label":"Gain","kind":"integer","default":1,"min":1,"max":4}],"components":[{"kind":"field","key":"gain"}]}}"#)?;
    let manager = source.share("manager")?;
    let db = source.share("database")?;
    drop(source);
    let target = br#"{"kind":"host"}"#;
    assert!(with_shared(&[manager.clone(), db.clone()], || open(target, None)).is_err());
    assert!(with_shared(std::slice::from_ref(&manager), || open(&config, None)).is_err());
    let mut clone = with_shared(&[manager], || open(target, None))?;
    let mut fresh = with_shared(&[db], || open(target, None))?;
    assert!(clone.call("snapshot", br#""linked.gain""#).is_ok());
    assert!(fresh.call("snapshot", br#""linked.gain""#).is_err());
    Ok(())
}

#[cfg(feature = "client-managers")]
#[test]
fn shared_viewer_keeps_identity() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = json(
        json!({"kind":"client","id":"org.example.viewer","version":"1.0.0","private_data":dir.path(),"bundled_plugins":dir.path()}),
    )?;
    let mut src = open(&config, None)?;
    let identity = src.call("identity", &[])?;
    let viewer = src.share("viewer")?;
    drop(src);
    assert!(with_shared(std::slice::from_ref(&viewer), || open(&config, None)).is_err());
    let mut target = with_shared(&[viewer], || open(br#"{"kind":"client"}"#, None))?;
    assert_eq!(target.call("identity", &[])?, identity);
    Ok(())
}

#[cfg(feature = "client-managers")]
#[test]
fn viewer_builtin_metadata_survives_input_release() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut config = json!({"kind":"client","id":"org.example.viewer","version":"1.0.0","private_data":dir.path(),"bundled_plugins":dir.path(),
        "builtins":[{"id":"core.sample","name":"Example","contract":"video-filter/1","version":"1.2.3","settings":[{"key":"gain","label":"Gain","kind":"integer","default":1,"min":1,"max":4}]}]});
    let mut manager = open(&json(&config)?, None)?;
    let duplicate = config["builtins"][0].clone();
    config["builtins"].as_array_mut().unwrap().push(duplicate);
    assert!(open(&json(&config)?, None).is_err());
    drop(config);
    let state = String::from_utf8(manager.call("state", &[])?).unwrap();
    assert!(state.contains("core.sample"));
    assert!(state.contains("gain"));
    Ok(())
}

// Mirror host-plugins/capi/tests/owner_operation.c with delivery markers and
// the same negative provider and decorator codes.
#[cfg(feature = "host-managers")]
#[test]
fn framed_call_short_circuits_withholds_and_preserves_codes() -> Result<()> {
    use std::sync::Mutex;
    for registration in [
        "operation.register",
        "operation.register_video",
        "operation.register_capture",
    ] {
        let dir = tempfile::tempdir()?;
        let config = json(json!({"kind":"host","database":dir.path().join("db")}))?;
        let history = Arc::new(Mutex::new(String::new()));
        let log = history.clone();
        let mode = Arc::new(AtomicUsize::new(0));
        let case = mode.clone();
        let peer = Peer::new(move |method, input| {
            let c = case.load(Ordering::Relaxed);
            let step = match method {
                "operation.wrap.before" => '[',
                "operation.wrap.after" => ']',
                "operation.sample.owner" => 'O',
                "operation.alt.replace" => 'R',
                _ if method.ends_with(".open") || method.ends_with(".close") => return Ok(vec![]),
                _ => return Err(Error::unsupported()),
            };
            log.lock().unwrap().push(step);
            let code = match (c, step) {
                (1, '[') | (2, 'O' | 'R') | (3, ']') => return Ok(vec![0]),
                (4, 'O' | 'R') => -23i32,
                (5, ']') => -15i32,
                _ => return Ok([&[1][..], input].concat()),
            };
            Ok([&[2][..], &code.to_le_bytes()].concat())
        });
        let mut m = open(&config, Some(peer))?;
        m.call(registration,br#"{"id":"sample","title":"Sample","framed":true,"plugins":[{"id":"wrap","title":"Wrap","before":true,"after":true},{"id":"alt","title":"Alt","replace":true}]}"#)?;
        let snapshot: Value = parse(&m.call("snapshot", br#""wrap""#)?)?;
        m.call(
            "set_enabled",
            &json(json!({"id":"wrap","revision":snapshot["revision"],"enabled":true}))?,
        )?;
        for terminal in ['O', 'R'] {
            if terminal == 'R' {
                let snapshot: Value = parse(&m.call("snapshot", br#""sample""#)?)?;
                m.call(
                    "operation.select",
                    &json(json!({"id":"sample","revision":snapshot["revision"],"provider":"alt"}))?,
                )?;
            }
            m.call("operation.open", br#"{"id":"sample","session":null}"#)?;
            for (c, order) in [
                (0, "[O]"),
                (1, "["),
                (2, "[O"),
                (3, "[O]"),
                (4, "[O"),
                (5, "[O]"),
                (6, "O"),
            ] {
                mode.store(c, Ordering::Relaxed);
                let result = m.call("operation.call", &[]);
                let last: Value = parse(&m.call("operation.last", &[])?)?;
                assert_eq!(
                    std::mem::take(&mut *history.lock().unwrap()),
                    order.replace('O', &terminal.to_string())
                );
                match c {
                    4 | 5 => {
                        let error = result.unwrap_err();
                        if registration != "operation.register" {
                            assert_eq!(error.message, "media operation failed; see operation.last");
                        }
                        let origin = if c == 5 {
                            "wrap"
                        } else if terminal == 'R' {
                            "alt"
                        } else {
                            "sample"
                        };
                        assert_eq!(last["id"], origin);
                        assert_eq!(last["delivered"], false);
                        assert_eq!(last.get("violation"), Some(&Value::Null));
                        assert_eq!(last["decision"]["disposition"]["Changed"], "FailOperation");
                        assert_eq!(last["cause_code"], if c == 4 { -23 } else { -15 });
                    }
                    1..=3 => {
                        assert_eq!(result?, [0]);
                        assert_eq!(last["delivered"], false);
                        if c == 3 {
                            assert_eq!(last["decision"]["disposition"]["Changed"], "Degrade");
                        }
                    }
                    _ => {
                        assert_eq!(result?, [1]);
                        assert_eq!(last["delivered"], true);
                        for key in ["id", "cause_code", "violation"] {
                            assert!(last.get(key).is_none());
                        }
                    }
                }
            }
            m.call("operation.close", &[])?;
        }
    }
    Ok(())
}

#[cfg(feature = "host-managers")]
#[test]
fn item_resource_is_borrowed_only_while_dispatching() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = json(json!({"kind":"host","database":dir.path().join("db")}))?;
    let owner = Arc::new(AtomicUsize::new(0));
    let p = std::num::NonZeroUsize::new(Arc::as_ptr(&owner).expose_provenance()).unwrap();
    let peer = Peer::new(move |method, _| {
        assert_eq!(method, "operation.sample.owner");
        assert_eq!(view("item", "operation.item")?, (p, 0));
        Ok(vec![1])
    });
    let mut m = open(&config, Some(peer))?;
    m.call(
        "operation.register",
        br#"{"id":"sample","title":"Sample","framed":true,"plugins":[]}"#,
    )?;
    m.call("operation.open", br#"{"id":"sample","session":null}"#)?;
    assert!(m.call("operation.call_item", br#""frame""#).is_err());
    let result = with_test_resource("frame", "operation.item", p, 0, owner, || {
        m.call("operation.call_item", br#""frame""#)
    })?;
    assert_eq!(result, [1]);
    assert!(view("item", "operation.item").is_err());
    Ok(())
}

#[cfg(feature = "host-managers")]
#[test]
fn around_decorator_can_fallback_synthesize_forward_and_observe_idle() -> Result<()> {
    for registration in [
        "operation.register",
        "operation.register_capture",
        "operation.register_video",
    ] {
        let dir = tempfile::tempdir()?;
        let config = json(json!({"kind":"host","database":dir.path().join("db")}))?;
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let mode = Arc::new(AtomicUsize::new(0));
        let case = mode.clone();
        let peer = Peer::new(move |method, input| {
            let c = case.load(Ordering::Relaxed);
            match method {
                "operation.sample.owner" => {
                    count.fetch_add(1, Ordering::Relaxed);
                    Ok(match c {
                        0 | 4 | 5 => [&[2][..], &(-23i32).to_le_bytes()].concat(),
                        1 => vec![0],
                        _ => vec![1, 42],
                    })
                }
                "operation.wrapper.around" => {
                    if c == 2 {
                        return Ok(b"{\"result\":\"deliver\",\"decision\":{\"disposition\":\"Fulfilled\"}}\nnew".to_vec());
                    }
                    let inner = service("operation.next", input)?;
                    assert!(service("operation.next", input).is_err());
                    let n = inner.iter().position(|c| *c == b'\n').unwrap();
                    let status: Value = parse(&inner[..n])?;
                    if c == 0 || c == 4 || c == 5 {
                        assert_eq!(status["cause_code"], -23)
                    }
                    if c == 1 {
                        assert_eq!(status["result"], "idle");
                    }
                    if c == 3 {
                        assert_eq!(&inner[n + 1..], &[42]);
                    }
                    if c == 3 || c == 4 {
                        return Ok(b"{\"result\":\"forward\"}\n".to_vec());
                    }
                    if c == 5 {
                        return Ok(b"{\"result\":\"deliver\"}\nbad".to_vec());
                    }
                    let mut result = json(
                        json!({"result":"deliver","decision":{"disposition":{"Changed":"UseFallback"},
                        "explanation":{"warning":"Used backup","reason":"No item available","outcome":"Sending backup","action":"UseFallback","operation":"operation.call","audit_id":123}}}),
                    )?;
                    result.extend(b"\nbackup");
                    Ok(result)
                }
                _ if method.ends_with(".open") || method.ends_with(".close") => Ok(vec![]),
                _ => Err(Error::unsupported()),
            }
        });
        let mut m = open(&config, Some(peer))?;
        m.call(registration,br#"{"id":"sample","title":"Sample","framed":true,"plugins":[{"id":"wrapper","title":"Wrapper","around":true}]}"#)?;
        let snapshot: Value = parse(&m.call("snapshot", br#""wrapper""#)?)?;
        m.call(
            "set_enabled",
            &json(json!({"id":"wrapper","revision":snapshot["revision"],"enabled":true}))?,
        )?;
        m.call("operation.open", br#"{"id":"sample","session":null}"#)?;
        for c in 0..=6 {
            mode.store(c, Ordering::Relaxed);
            let result = m.call("operation.call", &[]);
            let last: Value = parse(&m.call("operation.last", &[])?)?;
            match c {
                0 | 1 => {
                    assert_eq!(result?, b"\x01backup");
                    assert_eq!(last["decision"]["explanation"]["audit_id"], 123);
                }
                2 => assert_eq!(result?, b"\x01new"),
                4 => {
                    assert!(result.is_err());
                    assert_eq!(last["cause_code"], -23);
                }
                5 => {
                    assert!(result.is_err());
                    assert_eq!(last["decision"]["disposition"]["Changed"], "FailOperation");
                }
                _ => assert_eq!(result?, [1, 42]),
            }
            assert!(service("operation.next", b"").is_err());
        }
        assert_eq!(calls.load(Ordering::Relaxed), 6);
    }
    Ok(())
}

#[cfg(feature = "host-managers")]
#[test]
fn shared_operations_isolate_streams_and_lend_session_only_during_open() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = json(json!({"kind":"host","database":dir.path().join("db")}))?;
    let state = Arc::new(AtomicUsize::new(0));
    let address = std::num::NonZeroUsize::new(Arc::as_ptr(&state).expose_provenance()).unwrap();
    let factory = Peer::new(move |method, bytes| match method {
        "operation.wrap.open" => {
            assert_eq!(view("session", "operation.session")?, (address, 0));
            service("worker.reserve", br#""independent""#)?;
            let request: Value = parse(bytes)?;
            if request["session"] == 2 {
                return Err(Error::failed("disabled for this session"));
            }
            Ok(vec![])
        }
        "operation.wrap.before" => {
            assert!(view("session", "operation.session").is_err());
            Ok(vec![7])
        }
        "operation.wrap.close" => Ok(vec![]),
        _ => Err(Error::unsupported()),
    });
    let mut manager = open(&config, Some(factory))?;
    manager.call("operation.register",br#"{"id":"sample","title":"Sample","plugins":[{"id":"wrap","title":"Wrap","before":true}]}"#)?;
    let snapshot: Value = parse(&manager.call("snapshot", br#""wrap""#)?)?;
    manager.call(
        "set_enabled",
        &json(json!({"id":"wrap","revision":snapshot["revision"],"enabled":true}))?,
    )?;
    let capability = manager.share("operations")?;
    drop(manager);
    let connect = |id: u8| -> Result<Box<dyn Endpoint>> {
        let owner = Peer::new(move |method, input| {
            assert_eq!(method, "operation.sample.owner");
            Ok([input, &[id]].concat())
        });
        let mut stream = with_shared(std::slice::from_ref(&capability), || {
            open(br#"{"kind":"operations"}"#, Some(owner))
        })?;
        assert!(stream.share("database").is_err());
        assert!(stream.call("catalog", b"").is_err());
        assert!(stream.call("operation.select", b"{}").is_err());
        let request = json(json!({"id":"sample","session":id,"session_slot":"seat"}))?;
        with_test_resource(
            "seat",
            "operation.session",
            address,
            0,
            state.clone(),
            || stream.call("operation.open", &request),
        )?;
        Ok(stream)
    };
    let mut first = connect(1)?;
    let mut second = connect(2)?;
    drop(capability);
    assert_eq!(first.call("operation.call", &[])?, [7, 1]);
    let status: Value = parse(&second.call("operation.status", &[])?)?;
    assert_eq!(status["skipped"], json!(["wrap"]));
    assert_eq!(
        status["skipped_details"][0]["decision"]["disposition"]["Changed"],
        "Degrade"
    );
    assert!(status["skipped_details"][0].get("violation").is_some());
    assert_eq!(status["skipped_details"][0]["cause_code"], 2);
    first.call("operation.close", &[])?;
    assert_eq!(second.call("operation.call", &[])?, [2]);
    Ok(())
}

#[cfg(all(feature = "client-managers", feature = "client-modules"))]
#[test]
fn viewer_module_inventory_uses_player_modules_without_playback() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = json(
        json!({"kind":"client","id":"org.example.viewer","version":"1.0.0",
        "private_data":dir.path(),"bundled_plugins":dir.path(),
        "builtins":[{"id":"core.sample","name":"Example","contract":"video-filter/1","version":"1.2.3"}]}),
    )?;
    let mut manager = open(&config, None)?;
    let list: Value = parse(&manager.call("module", br#"["list",null]"#)?)?;
    let modules = list["modules"].as_array().unwrap();
    for name in [
        "client.device.redirection",
        "client.input.policy",
        "client.video.hud",
        "client.launcher.input",
        "client.input.devices",
        "core.sample",
    ] {
        assert!(
            modules.iter().any(|entry| entry["id"] == name),
            "{name} missing in {list}"
        );
    }
    if std::env::var_os("STREAMING_MODULES").is_none() {
        // With no operator pin, the manager must resolve the module but reject
        // an update before accessing any network source.
        for id in ["client.video.hud", "client.input.devices"] {
            let err = manager.call("module", &json(["update", id])?).unwrap_err();
            assert!(err.message.contains("no pinned source"), "{}", err.message);
        }
        let selection: Value =
            parse(&manager.call("module", br#"["launcher-path","client.launcher.input"]"#)?)?;
        assert!(selection["path"].is_null());
    }
    Ok(())
}

#[cfg(feature = "host-managers")]
#[test]
fn byte_owner_factory_scopes_session_cancellation_and_decisions() -> Result<()> {
    use std::sync::Mutex;
    let dir = tempfile::tempdir()?;
    let config = json(json!({"kind":"host","database":dir.path().join("db")}))?;
    let events = Arc::new(Mutex::new(Vec::new()));
    let calls = events.clone();
    let peer = Peer::new(move |method, input| {
        let cancelled: bool = parse(&service("operation.cancelled", b"")?)?;
        calls.lock().unwrap().push((method.to_owned(), cancelled));
        match method {
            "operation.sample.open" => {
                let request: Value = parse(input)?;
                assert!(request["snapshot"].is_null());
                service("worker.reserve", br#""independent""#)?;
                if request["session"] == "reject" {
                    return Err(Error::invalid("unavailable"));
                }
                assert_eq!(request["session"], "ready");
                Ok(vec![])
            }
            "operation.sample.owner" => {
                if input == b"invalid" {
                    return Ok(b"{\"result\":\"deliver\"}\nmissing".to_vec());
                }
                let mut reply = json(
                    json!({"result":"deliver","decision":{"disposition":{"Changed":"UseFallback"},
                    "explanation":{"warning":"Using fallback","action":"UseFallback","reason":"Primary unavailable","outcome":"Backup delivered","audit_id":160,"operation":"operation.call"}}}),
                )?;
                reply.extend(b"\nbackup");
                Ok(reply)
            }
            "operation.sample.close" => Ok(vec![]),
            _ => Err(Error::unsupported()),
        }
    });
    let mut m = open(&config, Some(peer))?;
    m.call(
        "operation.register",
        br#"{"id":"sample","title":"Sample","framed":true,"plugins":[]}"#,
    )?;
    assert!(
        m.call(
            "operation.open",
            br#"{"id":"sample","session":"reject","owner_factory":true}"#
        )
        .is_err()
    );
    assert_open_failure(&mut *m, "sample", 1)?;
    m.call(
        "operation.open",
        br#"{"id":"sample","session":"ready","owner_factory":true}"#,
    )?;
    assert_eq!(m.call("operation.last", b"")?, b"null");
    assert!(m.call("operation.call", b"invalid").is_err());
    assert_eq!(m.call("operation.call", b"ok")?, b"\x01backup");
    let last: Value = parse(&m.call("operation.last", b"")?)?;
    assert_eq!(last["decision"]["explanation"]["audit_id"], 160);
    assert!(service("operation.cancelled", b"").is_err());
    m.call("operation.close", b"")?;
    drop(m);
    assert_eq!(
        *events.lock().unwrap(),
        vec![
            ("operation.sample.open".into(), false),
            ("operation.sample.open".into(), false),
            ("operation.sample.owner".into(), false),
            ("operation.sample.owner".into(), false),
            ("operation.sample.close".into(), true),
        ]
    );
    Ok(())
}

#[cfg(feature = "host-managers")]
fn assert_open_failure(m: &mut dyn Endpoint, id: &str, code: i32) -> Result<()> {
    let last: Value = parse(&m.call("operation.last", b"")?)?;
    assert_eq!(last["id"], id);
    assert_eq!(last["cause_code"], code);
    assert_eq!(last.get("violation"), Some(&Value::Null));
    assert_eq!(last["decision"]["disposition"]["Changed"], "FailOperation");
    assert_eq!(
        last["decision"]["explanation"]["operation"],
        "operation.open"
    );
    assert_eq!(last["delivered"], false);
    assert!(!last.to_string().contains("private implementation"));
    Ok(())
}

#[cfg(feature = "host-managers")]
#[test]
fn failed_provider_open_retains_diagnostics_and_retires_context() -> Result<()> {
    for (method, provider) in [
        ("operation.register", "alt"),
        ("operation.register_capture", "sample"),
        ("operation.register_video", "sample"),
        ("operation.register_capture", "alt"),
        ("operation.register_video", "alt"),
    ] {
        let dir = tempfile::tempdir()?;
        let config = json(json!({"kind":"host","database":dir.path().join("db")}))?;
        let cleanups = Arc::new(AtomicUsize::new(0));
        let seen = cleanups.clone();
        let peer = Peer::new(move |method, input| match method {
            "operation.sample.open" | "operation.alt.open" => {
                let request: Value = parse(input)?;
                assert_eq!(request["snapshot"].is_null(), provider == "sample");
                assert_eq!(service("operation.cancelled", b"")?, b"false");
                service("worker.defer_cleanup", br#""scope""#)?;
                if request["session"] == "reject" {
                    return Err(Error {
                        code: -82,
                        message: "private implementation".into(),
                    });
                }
                Ok(vec![])
            }
            "worker.cleanup" => {
                assert_eq!(input, br#""scope""#);
                assert!(service("worker.cancelled", b"").is_err());
                seen.fetch_add(1, Ordering::Relaxed);
                json(())
            }
            "operation.sample.close" | "operation.alt.close" => Ok(vec![]),
            "operation.sample.owner" | "operation.alt.replace" => Ok(vec![1, 7]),
            _ => Err(Error::unsupported()),
        });
        let mut m = open(&config, Some(peer))?;
        m.call(method, br#"{"id":"sample","title":"Sample","framed":true,"plugins":[{"id":"alt","title":"Alternate","replace":true}]}"#)?;
        if provider == "alt" {
            let snapshot: Value = parse(&m.call("snapshot", br#""sample""#)?)?;
            m.call(
                "operation.select",
                &json(json!({"id":"sample","revision":snapshot["revision"],"provider":provider}))?,
            )?;
        }
        let error = m
            .call("operation.open", br#"{"id":"sample","session":"reject"}"#)
            .unwrap_err();
        assert!(!error.message.contains("private implementation"));
        assert_open_failure(&mut *m, provider, -82)?;
        assert!(service("worker.cancelled", b"").is_err());
        assert_eq!(cleanups.load(Ordering::Relaxed), 1);
        m.call("operation.open", br#"{"id":"sample","session":"ready"}"#)?;
        assert_eq!(m.call("operation.last", b"")?, b"null");
        assert_eq!(m.call("operation.call", b"")?, [1, 7]);
        assert_eq!(cleanups.load(Ordering::Relaxed), 1);
        m.call("operation.close", b"")?;
        assert_eq!(cleanups.load(Ordering::Relaxed), 2);
    }
    Ok(())
}

#[cfg(feature = "host-managers")]
#[test]
fn shared_queue_is_a_separate_capability() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let target = br#"{"kind":"queue"}"#;
    let mut config = json!({"kind":"host","database":dir.path().join("db")});
    assert!(open(target, None).is_err());
    let mut plain = open(&json(&config)?, None)?;
    assert!(plain.share("queue").is_err());
    assert_eq!(plain.call("updates.unknown", b"").unwrap_err().code, 3);
    drop(plain);
    config["inventory"] = json!({"distribution":{"version":"3.2.1"}});
    let source = open(&json(&config)?, None)?;
    let owner = source.share("manager")?;
    let grant = source.share("queue")?;
    drop(source);
    assert!(with_shared(std::slice::from_ref(&owner), || open(target, None)).is_err());
    assert!(with_shared(&[grant.clone(), owner], || open(target, None)).is_err());
    with_shared(&[grant], || {
        assert!(open(&json(&config)?, None).is_err());
        assert!(open(br#"{"kind":"queue","inventory":{}}"#, None).is_err());
        assert!(open(br#"{"kind":"queue","https":true}"#, None).is_err());
        let mut queue = open(target, None)?;
        for name in ["database", "operations", "manager", "queue"] {
            assert!(queue.share(name).is_err());
        }
        for op in [
            "catalog",
            "operation.status",
            "database.driver_dependencies",
        ] {
            assert_eq!(queue.call(op, &[]).unwrap_err().code, 3);
        }
        let status: Value = parse(&queue.call("updates.tick_at", b"1")?)?;
        assert_eq!(status["packages"][0]["installed"], "3.2.1");
        Ok(())
    })
}

#[cfg(feature = "host-managers")]
#[test]
fn shared_queue_keeps_one_active_job_and_respects_transport_retirement() -> Result<()> {
    use std::{
        fs,
        sync::{Mutex, mpsc},
        time::{Duration, Instant},
    };
    const TIMEOUT: Duration = Duration::from_secs(10);
    const TARGET: &[u8] = br#"{"kind":"queue"}"#;
    const CHECK: &[u8] = br#"{"action":"check"}"#;
    let dir = tempfile::tempdir()?;
    fs::write(
        dir.path().join("publisher.pem"),
        "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAGW9Hmv4TPLxc2/NdKkbLEzjilRmpkOPthrqX0Hpw3Uc=\n-----END PUBLIC KEY-----\n",
    )?;
    let path = dir.path().join("config.json");
    fs::write(
        &path,
        json(json!({"pinned_key":"publisher.pem","updates":{
            "version":"1.0.0","directory":"bundles","repository":"https://example.invalid"
        }}))?,
    )?;
    let config = json(json!({"kind":"host","database":dir.path().join("db"),
        "inventory":{"bundles":{"fixture":path}},"https":true}))?;
    // No real network. Pause the original host transport so a second thread
    // can inspect the same job and verify that overlapping work is refused.
    let (entered, calls) = mpsc::channel();
    let (done, resume) = mpsc::channel();
    let resume = Mutex::new(resume);
    let control = crate::retirement::Control::default();
    let runtime = control.0.clone();
    let peer = Peer::new(move |name, _| {
        let _permit = runtime.enter()?;
        entered.send(name.to_owned()).map_err(Error::failed)?;
        resume
            .lock()
            .unwrap()
            .recv_timeout(TIMEOUT)
            .map_err(Error::failed)?;
        Err(Error::failed("synthetic transport unavailable"))
    });
    let host = open(&config, Some(peer))?;
    let grant = host.share("queue")?;
    drop(host);
    let mut timer = with_shared(std::slice::from_ref(&grant), || open(TARGET, None))?;
    timer.call("updates.request", CHECK)?;
    assert_eq!(calls.recv_timeout(TIMEOUT).unwrap(), "updates.https");
    std::thread::spawn(move || {
        let mut admin = with_shared(&[grant], || open(TARGET, None)).unwrap();
        let status: Value = parse(&admin.call("updates.status", b"").unwrap()).unwrap();
        assert_eq!(status["busy"], "check");
        assert!(
            admin
                .call("updates.request", CHECK)
                .unwrap_err()
                .message
                .starts_with("conflict:")
        );
    })
    .join()
    .unwrap();
    done.send(()).unwrap();
    let idle = |timer: &mut dyn Endpoint| -> Result<()> {
        let start = Instant::now();
        loop {
            let status: Value = parse(&timer.call("updates.status", b"")?)?;
            if status["busy"].is_null() {
                assert_eq!(status["packages"][0]["error"], "repository");
                return Ok(());
            }
            assert!(start.elapsed() < TIMEOUT);
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    idle(&mut *timer)?;
    control.retire()?;
    timer.call("updates.request", CHECK)?;
    idle(&mut *timer)?;
    assert!(calls.try_recv().is_err());
    Ok(())
}
