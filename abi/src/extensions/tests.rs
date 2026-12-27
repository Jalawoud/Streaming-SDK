use super::*;
use host::outcome::contract::{self, Effect, Scenario};
use serde_json::Value;
use std::sync::{Arc, Mutex};
fn call(e: &mut dyn Endpoint, method: &str, input: Value) -> Value {
    parse(&e.call(method, &json(input).unwrap()).unwrap()).unwrap()
}

#[test]
fn stage_checks_and_retires_failed_handlers() {
    let response = Arc::new(Mutex::new(Vec::new()));
    let peer = response.clone();
    let retirement = Arc::new(Mutex::new(Vec::new()));
    let trace = retirement.clone();
    let mut e = open(
        b"{}",
        Some(Peer::new(move |m, _| match m {
            "extensions.process/gain" => Ok(peer.lock().unwrap().clone()),
            "extensions.open/gain" => {
                assert_eq!(service("worker.cancelled", b"")?, b"false");
                service("worker.defer_cleanup", br#""gain""#)?;
                trace.lock().unwrap().push("open");
                Ok(vec![])
            }
            "extensions.close/gain" => {
                assert!(service("worker.cancelled", b"").is_err());
                trace.lock().unwrap().push("close");
                Ok(vec![])
            }
            "worker.cleanup" => {
                trace.lock().unwrap().push("cleanup");
                json(())
            }
            _ => Err(Error::unsupported()),
        })),
    )
    .unwrap();
    let e = &mut *e;
    let snapshot = call(e, "stage.register", object!({"id":"gain","title":"Gain"}));
    assert_eq!(call(e, "stage.open", Value::Null)["active"], object!([]));
    call(
        e,
        "stage.save",
        object!({"id":"gain","revision":snapshot["revision"],"values":{"enabled":true}}),
    );
    assert_eq!(e.call("stage.process", b"old").unwrap(), b"old");
    contract::verify(|scenario| {
        assert_eq!(call(e, "stage.open", Value::Null)["active"][0][0], "gain");
        use Scenario::*;
        let success = object!({"disposition":"Fulfilled"});
        let change = |action: &str| object!({"disposition":{"Changed":action},"explanation":{"warning":"Issue","operation":"stage.process","action":action,"reason":"Failure","outcome":"Using alternative","audit_id":8}});
        let (ok, d) = match scenario {
            Fulfilled | Idle | Recovery => (true, success),
            Failed => (false, change("FailOperation")),
            ExplainedFallback => (true, change("UseFallback")),
            Unanswered => (true, object!({})),
            UnexplainedFallback => (true, object!({"disposition":{"Changed":"UseFallback"}})),
            ContradictoryDisposition => (false, success),
        };
        let mut reply = json(
            object!({"decision":d,"result":if ok{object!({"Ok":null})}else{object!({"Err":null})}}),
        )
        .unwrap();
        reply.push(b'\n');
        if scenario != Idle {
            reply.extend([0, 255, 1])
        }
        *response.lock().unwrap() = reply;
        let result = e.call("stage.process", b"original");
        let status = call(e, "stage.status", Value::Null);
        let last = &status["last"];
        let effect = match result {
            Ok(data) if data.is_empty() => Effect::Idle,
            Ok(data) => {
                assert_eq!(data, [0, 255, 1]);
                if last["decision"]["explanation"]["audit_id"] == 8 {
                    Effect::Fallback
                } else {
                    Effect::Delivered
                }
            }
            Err(_) => {
                assert_eq!(status["active"], object!([]));
                assert_eq!(e.call("stage.process", b"next").unwrap(), b"next");
                Effect::Failed
            }
        };
        (effect, last["violation"].is_string())
    });
    e.call("stage.close", &[]).unwrap();
    let trace = retirement.lock().unwrap();
    assert!(!trace.is_empty());
    for steps in trace.chunks(3) {
        assert_eq!(steps, ["open", "close", "cleanup"]);
    }
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn planning_and_generation_notifications_use_real_watch() {
    let (tx, rx) = std::sync::mpsc::channel();
    let peer = Peer::new(move |m, b| {
        let value = match m {
            "extensions.diagnostic" => {
                let _ = tx.send(parse::<Value>(b)?);
                return Err(Error::failed("sink unavailable"));
            }
            "extensions.prepare/one" => object!({"prefer_encoder":"test/cpu","rumble_percent":200}),
            "extensions.prepare/two" => object!({"prefer_encoder":"other","rumble_percent":0}),
            "extensions.event/one" | "extensions.event/two" => Value::Null,
            "extensions.input/x" => {
                assert_eq!(parse::<Value>(b)?["Key"]["usage"], 5);
                return json(object!({"Key":{"usage":6,"pressed":true}}));
            }
            "extensions.feedback/x" => return Ok(b.to_vec()),
            _ => return Err(Error::unsupported()),
        };
        json(object!({"result":{"Ok":value},"decision":Decision::fulfilled()}))
    });
    let mut endpoint = open(
        br#"{"listeners":["one","two"],"monitor":true,"input_hooks":["x"],"diagnostics":true}"#,
        Some(peer),
    )
    .unwrap();
    let e = &mut *endpoint;
    let begin = |generation: u64| object!({"stream":{"session_id":8,"generation":generation,"resuming":generation>1,"app_id":3,"width":1280,"height":720,"fps":60,"bitrate_bps":8000000,"codec":"H264","bit_depth":"Eight","chroma":"Yuv420","hdr_requested":false,"audio":true,"audio_duration_ms":5,"controller":true,"haptics_pcm":false},"remaining_ms":1000});
    let plan = call(e, "begin", begin(1));
    assert_eq!(plan["prefer_encoder"], "test/cpu");
    assert_eq!(plan["plan"]["rumble_percent"], 0);
    let warning = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(warning["operation"], "session.prepare");
    call(e, "activate", Value::Null);
    call(e, "connected", Value::Null);
    call(
        e,
        "application",
        object!(["starting", "running", "running"]),
    );
    assert_eq!(call(e, "monitor", Value::Null)["application"], "running");
    assert_eq!(
        call(e, "input", object!({"Key":{"usage":5,"pressed":true}}))["Key"]["usage"],
        6
    );
    assert_eq!(
        call(
            e,
            "feedback",
            object!([{"pad":0,"effect":{"Rumble":{"low":100,"high":100}}}])
        )[0]["effect"]["Rumble"]["low"],
        0
    );
    call(e, "pause", Value::Null);
    assert_eq!(call(e, "monitor", Value::Null)["paused"]["generation"], 1);
    call(e, "begin", begin(2));
    call(e, "activate", Value::Null);
    call(e, "connected", Value::Null);
    let snapshot = call(e, "monitor", Value::Null);
    assert!(snapshot["paused"].is_null());
    assert_eq!(snapshot["active"]["stream"]["generation"], 2);
    call(e, "finish", Value::Null);
    assert!(call(e, "monitor", Value::Null)["active"].is_null());
}
#[cfg(target_os = "linux")]
#[test]
fn trusted_empty_observer_list() {
    let config = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(config.path(), br#"{"hooks":[]}"#).unwrap();
    let mut e = open(b"{}", None).unwrap();
    assert_eq!(call(&mut *e, "observers.load", object!(config.path())), 0);
    assert_eq!(
        call(
            &mut *e,
            "observers.observe",
            object!({"attempt":1,"source":{"connector":1},"event":{"stage":"before"}})
        ),
        0
    );
}

#[cfg(target_os = "linux")]
#[test]
fn graph_attachment_preserves_optional_routes_and_rejects_bad_config() {
    let graph = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(graph.path(), br#"{"providers":[]}"#).unwrap();
    let config = json(object!({"graph":graph.path(),"monitor":true})).unwrap();
    let required = json(object!({"graph":graph.path(),"require_session_hooks":true})).unwrap();
    assert!(open(&required, None).is_err());
    let mut e = open(&config, None).unwrap();
    assert_eq!(call(&mut *e, "monitor", Value::Null)["revision"], 0);
    std::fs::write(graph.path(),br#"{"providers":[],"hooks":[{"name":"session.prepare.v1","timeout_ms":30,"participants":[{"interface":"acme.session","major":1,"operation":"prepare"}]}]}"#).unwrap();
    let mut session = open(&required, None).unwrap();
    let stream = object!({"session_id":8,"generation":1,"resuming":false,"app_id":3,"width":1280,"height":720,"fps":60,"bitrate_bps":8000000,"codec":"H264","bit_depth":"Eight","chroma":"Yuv420","hdr_requested":false,"audio":true,"audio_duration_ms":5,"controller":true,"haptics_pcm":false});
    let result = call(
        &mut *session,
        "begin",
        object!({"stream":stream,"remaining_ms":1000}),
    );
    assert_eq!(result["plan"], object!(StreamPlan::default()));
    std::fs::write(graph.path(), br#"{"providers":[],"unexpected":true}"#).unwrap();
    assert!(open(&config, None).is_err());
}

fn request() -> Value {
    object!({"stream":{"session_id":8,"generation":1,"resuming":false,"app_id":3,"width":2,"height":2,"fps":60,"bitrate_bps":8000000,"codec":"H264","bit_depth":"Eight","chroma":"Yuv420","hdr_requested":false,"audio":true,"audio_duration_ms":5,"controller":true,"haptics_pcm":false},"remaining_ms":1000})
}

#[test]
fn bound_media_uses_native_stacks_and_preserves_borrow_scopes() {
    let mut raw=br#"{"Cpu":{"width":2,"height":2,"format":"Rgba8","sequence":1,"timestamp_ns":2,"planes":[{"offset":0,"stride":8}]}}"#.to_vec();
    raw.push(b'\n');
    raw.extend(0..16);
    let mut encoded=br#"{"Output":{"sequence":1,"timestamp_ns":2,"keyframe":true,"after_reference_invalidation":false,"pyrowave":null}}"#.to_vec();
    encoded.extend([b'\n', 255, 0, 7]);
    let mut batch = (encoded.len() as u32).to_le_bytes().to_vec();
    batch.extend(encoded);
    let mut expected = batch.clone();
    *expected.last_mut().unwrap() = 9;
    let peer = Peer::new(move |op, b| match op {
        "extensions.audio/filter" => {
            assert_eq!(view("opus", "bytes")?.1, 3);
            assert_eq!(&b[8..], &[10, 11, 12]);
            Ok(vec![1, 2, 3])
        }
        "extensions.encoder/filter" => {
            assert_eq!(view("pixels", "bytes")?.1, 16);
            let mut frame = b.to_vec();
            *frame.last_mut().unwrap() = 42;
            Ok(frame)
        }
        "extensions.encode" => {
            assert_eq!(view("pixels", "bytes")?.1, 16);
            assert_eq!(b.last(), Some(&42));
            Ok(batch.clone())
        }
        "extensions.encoded/filter" => {
            assert_eq!(b, batch);
            let mut output = b.to_vec();
            *output.last_mut().unwrap() = 9;
            Ok(output)
        }
        _ => Err(Error::unsupported()),
    });
    let mut e = open(br#"{"media_hooks":["filter"]}"#, Some(peer)).unwrap();
    assert!(e.call("encoder", &raw).is_err());
    call(&mut *e, "begin", request());
    assert!(e.call("audio", b"bad").is_err());
    assert_eq!(e.call("audio", &[]).unwrap(), Vec::<u8>::new());
    let mut opus = 5u64.to_le_bytes().to_vec();
    opus.extend([10, 11, 12]);
    let output = e.call("audio", &opus).unwrap();
    assert_eq!(&output[..8], &opus[..8]);
    assert_eq!(&output[8..], &[1, 2, 3]);
    assert!(e.call("encoder", b"broken").is_err());
    assert_eq!(e.call("encoder", &raw).unwrap(), expected);
    assert!(view("pixels", "bytes").is_err());
    assert!(view("opus", "bytes").is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn capture_retains_descriptors_through_delivery_and_attaches_observers_once() {
    use std::os::fd::AsRawFd;
    let plane = tempfile::tempfile().unwrap();
    let original = plane.as_raw_fd();
    let events = Arc::new(Mutex::new(Vec::new()));
    let calls = events.clone();
    let callback = Peer::new(move |op, b| {
        calls.lock().unwrap().push(op.to_owned());
        match op {
            "extensions.acquire" => {
                if b.is_empty() {
                    return Ok(vec![]);
                }
                let mut bytes = json(
                    object!({"DmaBuf":{"width":2,"height":2,"sequence":1,"timestamp_ns":2,"fourcc":875713112,"modifier":0,"color":"Srgb","planes":[{"fd":original,"pitch":8,"offset":0}]}}),
                )?;
                bytes.push(b'\n');
                Ok(bytes)
            }
            "extensions.capture/inspect" | "extensions.deliver" => {
                let fd = view("plane0", "dmabuf.fd")?.0.get() - 1;
                assert_ne!(fd, original as usize);
                assert!(std::path::Path::new(&format!("/proc/self/fd/{fd}")).exists());
                Ok(vec![])
            }
            _ => Err(Error::unsupported()),
        }
    });
    let mut e = open(
        br#"{"monitor":true,"media_hooks":["inspect"]}"#,
        Some(callback),
    )
    .unwrap();
    let mut begin = request();
    begin["secondary"] = object!(true);
    call(&mut *e, "begin", begin);
    assert_eq!(call(&mut *e, "monitor", Value::Null)["revision"], 0);
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), br#"{"hooks":[]}"#).unwrap();
    let path = object!(file.path());
    assert_eq!(
        call(&mut *e, "observers.packages", path.clone()),
        object!([])
    );
    assert_eq!(call(&mut *e, "observers.load_plain", path.clone()), 0);
    assert_eq!(
        call(
            &mut *e,
            "observers.load_configured",
            object!({"path":path,"owner":"camera","settings":true})
        ),
        0
    );
    assert_eq!(call(&mut *e, "observers.is_empty", Value::Null), true);
    assert_eq!(call(&mut *e, "observers.len", Value::Null), 0);
    let source = object!({"connector":1});
    call(&mut *e, "observers.append", source.clone());
    assert!(e.call("observers.append", &json(source).unwrap()).is_err());
    assert_eq!(e.call("capture", b"").unwrap(), b"false");
    assert_eq!(e.call("capture", b"next").unwrap(), b"true");
    assert_eq!(
        *events.lock().unwrap(),
        [
            "extensions.acquire",
            "extensions.acquire",
            "extensions.capture/inspect",
            "extensions.deliver"
        ]
    );
    assert!(view("plane0", "dmabuf.fd").is_err());
    assert!(plane.metadata().is_ok());
}

#[test]
fn shared_storage_uses_live_manager_and_rejects_conflicting_sources() {
    let database = Database::in_memory().unwrap();
    let manager = Manager::new(database.clone());
    let registry = Shared::new(manager.clone());
    let storage = Shared::new(database);
    let mut e = with_shared(std::slice::from_ref(&registry), || {
        open(b"{}", Some(Peer::new(|_, _| Ok(vec![]))))
    })
    .unwrap();
    let stage = call(
        &mut *e,
        "stage.register",
        object!({"id":"sample","title":"Sample"}),
    );
    assert_eq!(
        manager.snapshot("sample").unwrap().revision,
        stage["revision"].as_u64().unwrap()
    );
    assert!(with_shared(std::slice::from_ref(&storage), || open(b"{}", None)).is_ok());
    assert!(
        with_shared(std::slice::from_ref(&registry), || open(
            br#"{"database":"another"}"#,
            None
        ))
        .is_err()
    );
    assert!(with_shared(&[registry, storage], || open(b"{}", None)).is_err());
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn sealed_graph_must_already_authorize_both_listener_and_participant() {
    let participant = object!({"interface":"acme.session","major":1,"operation":"prepare"});
    let grant = object!({"interface":"vibeshine.hooks","major":1,"operation":"session.prepare.v1"});
    let share = |grants: Value| {
        let callback = Peer::new(|m, b| {
            assert_eq!(m, "provider.call");
            let v: Value = parse(b)?;
            assert_eq!(v["caller"], "builtin:moonlight");
            assert_eq!(v["operation"], "prepare");
            json(
                object!({"result":{"Ok":{"prefer_encoder":"cpu"}},"decision":Decision::fulfilled()}),
            )
        });
        let config = object!({"caller":"moonlight","grants":grants,"builtins":[{"owner":"host.profile","descriptor":{"id":"acme.session","major":1,"minor":0,"operations":["prepare"]}}]});
        let mut broker = crate::broker::open(&json(config).unwrap(), Some(callback)).unwrap();
        broker.call("hook",&json(object!({"name":"session.prepare.v1","timeout_ms":30,"participants":[participant]})).unwrap()).unwrap();
        broker.call("activate", b"").unwrap();
        broker.share("graph").unwrap()
    };
    for limited in [object!([grant]), object!([participant])] {
        assert!(with_shared(&[share(limited)], || open(b"{}", None)).is_err());
    }
    let authorized = [share(object!([grant, participant]))];
    assert!(with_shared(&authorized, || open(br#"{"monitor":true}"#, None)).is_err());
    let mut e = with_shared(&authorized, || open(b"{}", None)).unwrap();
    drop(authorized);
    let start = call(&mut *e, "begin", request());
    assert_eq!(start["prefer_encoder"], "cpu");
}

#[test]
fn application_scope_outlives_batches_pause_and_aborted_resume() -> Result<()> {
    use host::session::Phase;
    let (tx, rx) = std::sync::mpsc::channel();
    let actions = Arc::new(Mutex::new(Vec::new()));
    let calls = actions.clone();
    let peer = Peer::new(move |method, data| {
        let result = match method {
            "extensions.prepare/events" => object!({}),
            "extensions.event/events" => {
                let event: SessionEvent = parse(data)?;
                if let Phase::Application(phase) = event.phase {
                    let _ = tx.send((event.stream.generation, phase));
                }
                Value::Null
            }
            m if m.starts_with("extensions.application.") => {
                calls
                    .lock()
                    .unwrap()
                    .push((m.to_owned(), parse::<StreamInfo>(data)?.generation));
                if m.ends_with("/broken") {
                    return Err(Error::failed("partial open"));
                }
                return Ok(vec![]);
            }
            _ => return Err(Error::unsupported()),
        };
        json(object!({"result":{"Ok":result},"decision":Decision::fulfilled()}))
    });
    let mut host = open(
        br#"{"listeners":["events"],"application_hooks":["first","broken","last"]}"#,
        Some(peer),
    )?;
    assert!(host.call("application", b"[]").is_err());
    call(&mut *host, "begin", request());
    assert!(host.call("application", br#"["invalid"]"#).is_err());
    assert!(actions.lock().unwrap().is_empty());
    host.call("application", b"[]")?;
    host.call("application", br#"["starting","running"]"#)?;
    host.call("application", br#"["running","running"]"#)?;
    host.call("activate", &[])?;
    host.call("connected", &[])?;
    host.call("pause", &[])?;
    let mut resume = request();
    resume["stream"]["resuming"] = object!(true);
    resume["stream"]["generation"] = object!(2);
    call(&mut *host, "begin", resume.clone());
    host.call("finish", &[])?;
    assert_eq!(actions.lock().unwrap().len(), 3);
    resume["stream"]["generation"] = object!(3);
    call(&mut *host, "begin", resume);
    host.call("activate", &[])?;
    host.call("connected", &[])?;
    host.call("application", br#"["running","exited"]"#)?;
    for phase in [
        ApplicationPhase::Starting,
        ApplicationPhase::Running,
        ApplicationPhase::Exited,
    ] {
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), (1, phase));
    }
    host.call("finish", &[])?;
    assert_eq!(
        *actions.lock().unwrap(),
        [
            "open/first",
            "open/broken",
            "open/last",
            "close/last",
            "close/first"
        ]
        .map(|m| (format!("extensions.application.{m}"), 1))
    );
    assert!(host.call("application", b"[]").is_err());
    Ok(())
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn registry_shares_one_mailbox_and_monitor_across_secondary_threads() -> Result<()> {
    let (tx, rx) = std::sync::mpsc::channel();
    let peer = Peer::new(move |method, data| {
        let result = match method {
            "extensions.prepare/events" => {
                let _ = tx.send((
                    std::thread::current().id(),
                    Some(parse::<StreamInfo>(data)?.session_id),
                ));
                object!({"rumble_percent":53})
            }
            "extensions.event/events" => Value::Null,
            "extensions.cleanup/events" => {
                let _ = tx.send((std::thread::current().id(), None));
                return Ok(vec![]);
            }
            _ => return Err(Error::unsupported()),
        };
        json(object!({"result":{"Ok":result},"decision":Decision::fulfilled()}))
    });
    let mut primary = open(
        br#"{"listeners":[{"name":"events","cleanup":true}],"monitor":true}"#,
        Some(peer),
    )?;
    let registry = primary.share("registry")?;
    assert!(
        with_shared(std::slice::from_ref(&registry), || open(
            br#"{"monitor":true}"#,
            None
        ))
        .is_err()
    );
    assert!(
        with_shared(std::slice::from_ref(&registry), || open(
            br#"{"listeners":["another"]}"#,
            None
        ))
        .is_err()
    );
    assert_eq!(
        call(&mut *primary, "begin", request())["plan"]["rumble_percent"],
        53
    );
    primary.call("activate", &[])?;
    primary.call("connected", &[])?;
    let expected = call(&mut *primary, "monitor", Value::Null);
    let (thread, id) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(id, Some(8));
    std::thread::spawn(move || -> Result<()> {
        let mut secondary = with_shared(&[registry], || open(b"{}", None))?;
        let mut req = request();
        req["secondary"] = object!(true);
        req["stream"]["session_id"] = object!(12);
        req["stream"]["generation"] = object!(4);
        assert_eq!(
            call(&mut *secondary, "begin", req)["plan"]["rumble_percent"],
            53
        );
        secondary.call("activate", &[])?;
        secondary.call("connected", &[])?;
        assert_eq!(call(&mut *secondary, "monitor", Value::Null), expected);
        Ok(())
    })
    .join()
    .unwrap()?;
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        (thread, Some(12))
    );
    assert!(rx.try_recv().is_err());
    drop(primary);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        (thread, None)
    );
    Ok(())
}

#[test]
fn shared_bindings_reopen_only_the_selected_provider_on_its_thread() -> Result<()> {
    let (tx, rx) = std::sync::mpsc::channel();
    let peer = Peer::new(move |m, b| {
        let _ = tx.send((std::thread::current().id(), m.to_owned()));
        match m {
            "extensions.prepare/one" => json(
                object!({"result":{"Ok":{"rumble_percent":41}},"decision":Decision::fulfilled()}),
            ),
            "extensions.event/one" => {
                json(object!({"result":{"Ok":null},"decision":Decision::fulfilled()}))
            }
            "extensions.input/key" => Ok(b.to_vec()),
            "extensions.application.open/app" | "extensions.application.close/app" => Ok(vec![]),
            _ => Err(Error::unsupported()),
        }
    });
    let mut host = open(
        br#"{"listeners":["one"],"application_hooks":["app"],"input_hooks":["key"]}"#,
        Some(peer),
    )?;
    assert!(host.share("bindings").is_err());
    call(&mut *host, "begin", request());
    let bindings = host.share("bindings")?;
    assert!(with_shared(std::slice::from_ref(&bindings), || open(b"{}", None)).is_err());
    assert!(
        with_shared(&[bindings.clone(), host.share("registry")?], || open(
            br#"{"provider":"application"}"#,
            None
        ))
        .is_err()
    );
    drop(host);
    let thread = std::thread::spawn(move || -> Result<_> {
        for _ in 0..2 {
            let mut input = with_shared(std::slice::from_ref(&bindings), || {
                open(br#"{"provider":"input"}"#, None)
            })?;
            assert_eq!(call(&mut *input, "info", Value::Null)["session_id"], 8);
            assert_eq!(call(&mut *input, "plan", Value::Null)["rumble_percent"], 41);
            let key = object!({"Key":{"usage":8,"pressed":true}});
            assert_eq!(call(&mut *input, "input", key.clone()), key);
            assert!(input.call("audio", &[]).is_err());
            assert!(input.call("application", b"[]").is_err());
            assert!(input.call("begin", &json(request())?).is_err());
            assert!(input.share("registry").is_err());
        }
        let mut app = with_shared(&[bindings], || open(br#"{"provider":"application"}"#, None))?;
        app.call("application", br#"["starting"]"#)?;
        Ok(std::thread::current().id())
    })
    .join()
    .unwrap()?;
    let calls: Vec<_> = rx
        .try_iter()
        .filter(|(_, m)| !m.starts_with("extensions.event/"))
        .collect();
    assert_eq!(calls[0].1, "extensions.prepare/one");
    assert_eq!(
        calls[1..],
        [
            "input/key",
            "input/key",
            "application.open/app",
            "application.close/app"
        ]
        .map(|name| (thread, format!("extensions.{name}")))
    );
    Ok(())
}

#[test]
fn listener_services_follow_the_mailbox_lifetime() -> Result<()> {
    use host::session::Phase;
    let (tx, rx) = std::sync::mpsc::channel();
    let peer = Peer::new(move |method, data| {
        let register = |label: &str| -> Result<()> {
            assert_eq!(service("worker.cancelled", b"")?, b"false");
            service("worker.reserve", br#""independent""#)?;
            service("worker.defer_cleanup", &json(label)?)?;
            let _ = tx.send(label.to_owned());
            Ok(())
        };
        let value = match method {
            "extensions.prepare/ctx" => {
                assert_eq!(parse::<StreamInfo>(data)?.generation, 1);
                register("plan")?;
                object!({"rumble_percent":37})
            }
            "extensions.event/ctx" => {
                if parse::<SessionEvent>(data)?.phase == Phase::Preparing {
                    register("event")?;
                }
                Value::Null
            }
            "extensions.cleanup/ctx" => {
                assert!(service("worker.cancelled", b"").is_err());
                let _ = tx.send("listener".to_owned());
                return Ok(vec![]);
            }
            "worker.cleanup" => {
                assert!(service("worker.cancelled", b"").is_err());
                let _ = tx.send(format!("cleanup/{}", parse::<String>(data)?));
                return json(());
            }
            _ => return Err(Error::unsupported()),
        };
        json(object!({"result":{"Ok":value},"decision":Decision::fulfilled()}))
    });
    let mut host = open(
        br#"{"listeners":[{"name":"ctx","cleanup":true}]}"#,
        Some(peer),
    )?;
    assert_eq!(
        call(&mut *host, "begin", request())["plan"]["rumble_percent"],
        37
    );
    let next = || rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(next(), "plan");
    assert_eq!(next(), "event");
    host.call("finish", b"")?;
    assert!(rx.try_recv().is_err());
    drop(host);
    assert_eq!(next(), "listener");
    assert_eq!(next(), "cleanup/event");
    assert_eq!(next(), "cleanup/plan");
    Ok(())
}

#[test]
fn scoped_factories_install_only_after_open_and_unwind_even_partial_steps() -> Result<()> {
    use std::sync::atomic::{AtomicBool, Ordering};
    let actions = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = actions.clone();
    let first_audio = AtomicBool::new(true);
    let peer = Peer::new(move |method, data| {
        let log = |s: String| seen.lock().unwrap().push(s);
        if let Some(provider) = method
            .strip_prefix("extensions.")
            .and_then(|m| m.strip_suffix(".open/filter"))
        {
            let stream: StreamInfo = parse(data)?;
            assert_eq!(stream.generation, 1);
            assert_eq!(stream.session_id, 8);
            assert_eq!(service("worker.cancelled", b"")?, b"false");
            service("worker.reserve", br#""independent""#)?;
            service("worker.defer_cleanup", &json(provider)?)?;
            log(format!("open/{provider}"));
            if provider == "audio" && first_audio.swap(false, Ordering::SeqCst) {
                return Err(Error::failed("partial acquisition"));
            }
            return Ok(vec![]);
        }
        assert!(service("worker.cancelled", b"").is_err());
        if let Some(provider) = method
            .strip_prefix("extensions.")
            .and_then(|m| m.strip_suffix(".close/filter"))
        {
            assert_eq!(parse::<StreamInfo>(data)?.generation, 1);
            log(format!("close/{provider}"));
            return Ok(vec![]);
        }
        match method {
            "worker.cleanup" => {
                log(format!("cleanup/{}", parse::<String>(data)?));
                json(())
            }
            "extensions.input/filter" => Ok(data.to_vec()),
            "extensions.audio/filter" => Ok(vec![7]),
            "extensions.diagnostic" => Err(Error::failed("dropped warning")),
            _ => Err(Error::unsupported()),
        }
    });
    let mut host=open(br#"{"diagnostics":true,"application_hooks":["filter"],"input_hooks":[{"name":"filter","scoped":true}],"media_hooks":[{"name":"filter","scoped":true}]}"#,Some(peer))?;
    call(&mut *host, "begin", request());
    let key = object!({"Key":{"usage":9,"pressed":true}});
    assert_eq!(call(&mut *host, "input", key.clone()), key);
    let mut packet = 1u64.to_le_bytes().to_vec();
    packet.push(4);
    assert_eq!(host.call("audio", &packet)?, packet);
    host.call("application", b"[]")?;
    let bindings = host.share("bindings")?;
    let mut providers = vec!["input", "audio", "encoder"];
    #[cfg(any(
        target_os = "linux",
        windows,
        target_os = "macos",
        target_os = "android"
    ))]
    providers.push("capture");
    providers.push("application");
    let mut expected: Vec<_> = providers
        .iter()
        .map(|name| format!("open/{name}"))
        .collect();
    assert_eq!(*actions.lock().unwrap(), expected);
    host.call("finish", b"")?;
    for name in providers.iter().rev() {
        if *name != "audio" {
            expected.push(format!("close/{name}"));
        }
        expected.push(format!("cleanup/{name}"));
    }
    assert_eq!(*actions.lock().unwrap(), expected);
    let mut reopened = with_shared(&[bindings], || open(br#"{"provider":"audio"}"#, None))?;
    assert_eq!(reopened.call("audio", &packet)?[8], 7);
    drop(reopened);
    expected.extend(["open/audio", "close/audio", "cleanup/audio"].map(String::from));
    assert_eq!(*actions.lock().unwrap(), expected);
    Ok(())
}
