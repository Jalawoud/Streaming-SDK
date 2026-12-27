use super::*;
use host::{
    logging::Warning,
    outcome::contract::{self, Effect, Scenario},
};
use serde_json::{Value, json};
use std::{
    io,
    sync::{Arc, Mutex},
};

pub(super) const INFO:&[u8]=br#"{"session_id":1,"generation":4,"resuming":false,"app_id":3,"width":640,"height":480,"fps":60,"bitrate_bps":1000000,"codec":"H264","bit_depth":"Eight","chroma":"Yuv420","hdr_requested":false,"audio":true,"audio_duration_ms":5,"controller":true,"haptics_pcm":false}"#;
fn fulfilled(value: Value) -> Result<Vec<u8>> {
    json(json!({"result":{"Ok":value},"decision":{"disposition":"Fulfilled"}}))
}
fn call(endpoint: &mut dyn Endpoint, method: &str, bytes: &[u8]) -> Value {
    parse(&endpoint.call(method, bytes).unwrap()).unwrap()
}
#[test]
fn operation_contract_survives_dropped_diagnostic() {
    use Scenario::*;
    contract::verify(|scenario| {
        let change = |action| {
            Decision::explained(
                &Logger::new(|_| Err(io::ErrorKind::BrokenPipe.into())),
                Warning::new(
                    "Encoder request",
                    "Device busy",
                    "Use the alternate provider",
                )
                .for_operation("session.prepare", action)
                .with_audit_id(42),
            )
        };
        let decision = match scenario {
            Fulfilled | Idle | Recovery => Decision::fulfilled(),
            Failed | ContradictoryDisposition => change(FailureAction::FailOperation),
            ExplainedFallback => change(FailureAction::UseFallback),
            Unanswered => Decision::default(),
            UnexplainedFallback => parse(br#"{"disposition":{"Changed":"UseFallback"}}"#).unwrap(),
        };
        let result = match scenario {
            Failed => Err(()),
            Idle => Ok(StreamPlan::default()),
            _ => Ok(StreamPlan {
                rumble_percent: Some(0),
                ..Default::default()
            }),
        };
        let response = json(Completion { result, decision }).unwrap();
        let mut session = open(b"{}", Some(Peer::new(move |_, _| Ok(response.clone())))).unwrap();
        let reply = call(&mut *session, "prepare", INFO);
        let diagnostic = &reply["decision"]["explanation"];
        let violation = diagnostic["warning"] == "Portable plugin outcome violated its contract";
        let effect = if reply["result"].get("Err").is_some() {
            if !violation {
                assert_eq!(diagnostic["audit_id"], 42);
            }
            Effect::Failed
        } else if diagnostic["action"] == "UseFallback" {
            assert_eq!(diagnostic["audit_id"], 42);
            Effect::Fallback
        } else if reply["result"]["Ok"]["rumble_percent"] == 0 {
            Effect::Delivered
        } else {
            Effect::Idle
        };
        (effect, violation)
    });
}
#[test]
fn gated_transforms_media_and_cleanup() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let captures = log.clone();
    let peer = Peer::new(move |m, b| {
        captures.lock().unwrap().push(m.to_owned());
        match m {
            "session.prepare" => fulfilled(json!({"invert_left_y":false})),
            "session.event" => fulfilled(Value::Null),
            "session.input" => Ok(br#"{"PointerMove":{"dx":5,"dy":2}}"#.to_vec()),
            "session.feedback" => {
                Ok(br#"[{"pad":1,"effect":{"Rumble":{"low":3,"high":4}}}]"#.to_vec())
            }
            "session.invoke/player.control/2/get" => Ok(b.to_vec()),
            "session.opus/3/4" | "session.raw/1/2/1/1/1/4/4" | "session.video/2/3/1/0" => {
                assert_eq!(b, [0, 2, 3, 255]);
                Ok(vec![])
            }
            "session.cleanup" => Ok(vec![]),
            _ => panic!("unexpected callback"),
        }
    });
    let config=br#"{"cleanup":true,"input":true,"feedback":true,"observe":["opus","video","raw"],"invoke":[{"interface":"player.control","major":2,"operation":"get"}]}"#;
    let mut e = open(config, Some(peer)).unwrap();
    let packet = [0, 2, 3, 255];
    assert!(e.call("opus/3/4", &packet).is_err());
    assert!(e.call("invoke/player.control/1/get", &packet).is_err());
    assert_eq!(
        e.call("invoke/player.control/2/get", &packet).unwrap(),
        packet
    );
    assert_eq!(
        call(&mut *e, "prepare", INFO)["result"]["Ok"]["invert_left_y"],
        false
    );
    for op in ["opus/3/4", "raw/1/2/1/1/1/4/4", "video/2/3/1/0"] {
        assert_eq!(e.call(op, &packet).unwrap(), Vec::<u8>::new())
    }
    assert!(e.call("raw/1/2/1/1/1/4/3", &packet[..3]).is_err());
    assert!(e.call("input", br#"{"GamepadArrival":{"pad":1}}"#).is_err());
    assert_eq!(
        call(&mut *e, "input", br#"{"PointerMove":{"dx":1,"dy":2}}"#)["PointerMove"]["dx"],
        5
    );
    assert_eq!(
        call(
            &mut *e,
            "feedback",
            br#"[{"pad":1,"effect":{"Rumble":{"low":10,"high":12}}}]"#
        )[0]["effect"]["Rumble"]["low"],
        3
    );
    let event = json(json!({"stream":parse::<Value>(INFO).unwrap(),"phase":"paused"})).unwrap();
    assert_eq!(
        call(&mut *e, "event", &event)["decision"]["disposition"],
        "Fulfilled"
    );
    assert!(e.call("opus/3/4", &packet).is_err());
    e.call("cleanup", &[]).unwrap();
    assert!(e.call("cleanup", &[]).is_err());
    drop(e);
    assert_eq!(
        log.lock()
            .unwrap()
            .iter()
            .filter(|v| v.as_str() == "session.cleanup")
            .count(),
        1
    );
}
#[test]
fn plan_validation_and_screen_ownership() {
    let mut e = open(b"{}", None).unwrap();
    let merged = call(
        &mut *e,
        "merge",
        br#"[{"rumble_percent":101},{"rumble_percent":0},{"rumble_percent":12}]"#,
    );
    assert_eq!(merged["plan"]["rumble_percent"], 0);
    assert_eq!(merged["rejected"][0][0], 0);
    let screens = call(
        &mut *e,
        "screens",
        br#"[false,[["streaming","retained"],["retained"]]]"#,
    );
    assert_eq!(screens["selected"], 1);
    assert_eq!(screens["streaming"], 1);
    assert!(
        e.call("audio_plan", br#"{"left_percent":0,"right_percent":200}"#)
            .is_err()
    );
    assert_eq!(
        call(
            &mut *e,
            "rgb",
            b"[[[0,1000,0,0],[1000,0,0,0],[0,0,1000,0]],[7,15,1],255]"
        ),
        json!([15, 7, 1])
    );
}

#[test]
fn application_cleanup_runs_once_even_after_failed_attach() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let captures = log.clone();
    let peer = Peer::new(move |m, _| {
        captures.lock().unwrap().push(m.to_owned());
        if m == "session.application" {
            Err(Error::failed("start failure"))
        } else {
            Ok(vec![])
        }
    });
    let mut endpoint = open(br#"{"application":true}"#, Some(peer)).unwrap();
    assert!(endpoint.call("application", INFO).is_err());
    assert!(endpoint.call("application", INFO).is_err());
    endpoint.call("cleanup", &[]).unwrap();
    drop(endpoint);
    assert_eq!(
        *log.lock().unwrap(),
        ["session.application", "session.application.cleanup"]
    );
}

#[test]
fn probes_recheck_workload_generation_and_target() {
    let generations = Arc::new(std::sync::atomic::AtomicU64::new(1));
    let monitor = generations.clone();
    let peer = Peer::new(move |method, args| match method {
        "session.launch.current" => json(Some("valid-target")),
        "session.workload.generation" => {
            json(Some(monitor.load(std::sync::atomic::Ordering::Relaxed)))
        }
        "session.workload.member" => {
            let (pid, created): (u32, u64) = parse(args)?;
            if pid == 3 {
                monitor.store(2, std::sync::atomic::Ordering::Relaxed)
            }
            json(created == 5)
        }
        _ => Err(Error::unsupported()),
    });
    let mut s = open(b"{}", Some(peer)).unwrap();
    let e = &mut *s;
    assert_eq!(call(e, "launch.current", &[]), "valid-target");
    assert_eq!(
        call(e, "desktop.resources", br#""gamepads""#),
        json!(["gamepads"])
    );
    let managed = call(e, "desktop.managed", &[]);
    assert_eq!(
        call(e, "desktop.resources", br#""client-desktop""#),
        managed
    );
    assert_eq!(
        call(e, "desktop.resources", br#""job-limiter""#),
        json!(["job-limiter"])
    );
    assert!(e.call("desktop.resources", br#""unknown""#).is_err());
    assert_eq!(call(e, "workload.generation", &[]), 1);
    assert_eq!(call(e, "workload.owns", b"[1,2,5]"), true);
    assert_eq!(call(e, "workload.owns", b"[1,3,5]"), false);
    assert_eq!(call(e, "workload.owns", b"[1,2,5]"), false);
    assert_eq!(call(e, "workload.generation", &[]), 2);
}

#[test]
fn tuning_roundtrip_and_launch_scope() {
    let mut s = open(b"{}", None).unwrap();
    let e = &mut *s;
    let rows = json!([[1000, 0, 0, 0], [0, 750, 0, 0], [0, 0, 500, 0]]);
    let tuning = call(
        e,
        "matrix.write",
        &json((&rows, json!({"unrelated":{"Bool":false}}))).unwrap(),
    );
    assert_eq!(call(e, "matrix.read", &json(&tuning).unwrap()), rows);
    assert_eq!(
        call(e, "matrix.clear", &json(&tuning).unwrap()),
        json!({"unrelated":{"Bool":false}})
    );
    assert!(
        e.call("matrix.rows", b"[[1001,0,0,0],[0,0,0,0],[0,0,0,0]]")
            .is_err()
    );
    let mut info = parse::<StreamInfo>(INFO).unwrap();
    let plan = call(e, "launch.for_stream", &json((info, true, false)).unwrap());
    assert_eq!(call(e, "launch.new", b"[3,4,true,false]"), plan);
    info.resuming = true;
    assert_eq!(
        call(e, "launch.for_stream", &json((info, true, false)).unwrap()),
        Value::Null
    );
    assert_eq!(call(e, "gamepad.plan", b"[3,50,35,90]")["slots"], 3);
}

#[test]
fn supervised_listener_uses_a_private_owner_and_retires_it() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let observations = log.clone();
    let peer = Peer::new(move |method, _| {
        observations
            .lock()
            .unwrap()
            .push((method.to_owned(), std::thread::current().id()));
        match method {
            "session.prepare" => fulfilled(json!({"stick_deadzone":300})),
            "session.cleanup" => Ok(Vec::new()),
            _ => Err(Error::unsupported()),
        }
    });
    let mut s = open(br#"{"owner_thread":true,"cleanup":true}"#, Some(peer)).unwrap();
    assert_eq!(
        call(&mut *s, "prepare", INFO)["result"]["Ok"]["stick_deadzone"],
        300
    );
    s.call("cleanup", &[]).unwrap();
    let entries = log.lock().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[1].0, "session.cleanup");
    assert_ne!(entries[0].1, std::thread::current().id());
    assert_eq!(entries[0].1, entries[1].1);
}

#[test]
fn per_generation_media_hooks_forward_real_packets_and_revoke_views() {
    let order = Arc::new(Mutex::new(Vec::new()));
    let observed = order.clone();
    let peer = Peer::new(move |method, data| {
        let observed = |v: &str| observed.lock().unwrap().push(v.to_owned());
        match method {
            "session.prepare" => fulfilled(json!({})),
            "session.event" => fulfilled(Value::Null),
            "session.audio/2" => {
                observed("audio");
                Ok(data.iter().rev().copied().collect())
            }
            "session.encoder.input" => {
                observed("input");
                if view("pixels", "bytes")?.1 != 4 {
                    return Err(Error::failed("missing CPU lease"));
                }
                let mut answer = data.to_vec();
                *answer.last_mut().unwrap() = 7;
                Ok(answer)
            }
            "session.encoder.submit" => {
                observed("submit");
                if data.last() != Some(&7) {
                    return Err(Error::failed("input transform not forwarded"));
                }
                let mut answer=br#"{"Output":{"sequence":2,"timestamp_ns":123,"keyframe":true,"after_reference_invalidation":false,"pyrowave":null}}"#.to_vec();
                answer.extend_from_slice(b"\nabc");
                Ok(answer)
            }
            "session.encoder.output" => {
                observed("output");
                let mut answer = data.to_vec();
                *answer.last_mut().unwrap() = b'd';
                Ok(answer)
            }
            "session.monitor" => {
                let meta = parse::<Value>(data)?;
                let kind = meta["media"]["kind"].as_str().unwrap();
                observed(kind);
                let (_, size) = view("plane0", "bytes")?;
                if size != if kind == "raw" { 4 } else { 3 } {
                    return Err(Error::failed("incorrect monitor view"));
                }
                Ok(vec![])
            }
            _ => Err(Error::unsupported()),
        }
    });
    let mut s = open(
        br#"{"pipeline":{"encoder":true,"audio":true,"monitor":["opus","raw","video"]}}"#,
        Some(peer),
    )
    .unwrap();
    let mut audio = 2u64.to_le_bytes().to_vec();
    audio.extend_from_slice(b"123");
    assert!(s.call("stream.audio", &audio).is_err());
    s.call("prepare", INFO).unwrap();
    assert_eq!(s.call("stream.audio", &audio).unwrap(), b"321");
    let mut frame=br#"{"Cpu":{"width":1,"height":1,"format":"Rgba8","sequence":2,"timestamp_ns":123,"color":null,"planes":[{"offset":0,"stride":4}]}}"#.to_vec();
    frame.extend_from_slice(b"\n1234");
    assert!(
        s.call("stream.encoder", &frame)
            .unwrap()
            .ends_with(b"\nabd")
    );
    assert_eq!(
        *order.lock().unwrap(),
        ["opus", "audio", "input", "raw", "submit", "video", "output"]
    );
    assert!(view("plane0", "bytes").is_err());
    assert!(view("pixels", "bytes").is_err());
    s.call(
        "event",
        &json(SessionEvent {
            stream: parse(INFO).unwrap(),
            phase: host::session::Phase::Paused,
        })
        .unwrap(),
    )
    .unwrap();
    assert!(s.call("stream.encoder", &frame).is_err());
    assert!(s.call("stream.audio", &audio).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn native_observer_and_capture_hooks_borrow_and_return_descriptor_ownership() {
    use std::{num::NonZeroUsize, os::fd::AsRawFd};
    // An inert FD exercises transport and lifetime. A GPU importer must
    // independently check the actual surface and synchronization.
    let file = std::fs::File::open("/dev/null").unwrap();
    let fd = file.as_raw_fd();
    let peer = Peer::new(move |method, data| match method {
        "session.prepare" => fulfilled(json!({})),
        "session.native" | "session.capture" | "session.capture.output" => {
            let (pin, len) = view("plane0", "dmabuf.fd")?;
            let borrowed = pin.get() - 1;
            if len != 0
                || borrowed == fd as usize
                || !std::path::Path::new(&format!("/proc/self/fd/{borrowed}")).exists()
            {
                return Err(Error::failed("invalid descriptor lifetime"));
            }
            if method == "session.native" && parse::<Value>(data)?["media"]["storage"] != "dmabuf" {
                return Err(Error::failed("unexpected storage"));
            }
            if method == "session.capture.output" {
                return Ok(b"delivered".to_vec());
            }
            Ok(Vec::new())
        }
        _ => Err(Error::unsupported()),
    });
    let mut s = open(
        br#"{"observe":["raw"],"pipeline":{"capture":true}}"#,
        Some(peer),
    )
    .unwrap();
    s.call("prepare", INFO).unwrap();
    let native=br#"{"sequence":2,"timestamp_ns":123,"width":2,"height":2,"surface":{"storage":"dmabuf","fourcc":875713112,"modifier":0,"planes":[{"resource":"source","stride":8,"offset":0}]}}"#;
    assert!(s.call("native", native).is_err());
    with_test_resource(
        "source",
        "dmabuf.fd",
        NonZeroUsize::new(fd as usize + 1).unwrap(),
        0,
        file.try_clone().unwrap(),
        || {
            assert_eq!(s.call("native", native).unwrap(), b"null");
        },
    );
    assert!(view("plane0", "dmabuf.fd").is_err());
    let mut packet=json(json!({"DmaBuf":{"width":2,"height":2,"sequence":2,"timestamp_ns":123,"fourcc":875713112,"modifier":0,"color":"Srgb","planes":[{"fd":fd,"offset":0,"pitch":8}]}})).unwrap();
    packet.push(b'\n');
    assert_eq!(s.call("stream.capture", &packet).unwrap(), b"delivered");
    assert!(file.metadata().is_ok());
    assert!(view("plane0", "dmabuf.fd").is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn approved_c_listener_retains_its_owner_until_cleanup() {
    use std::{num::NonZeroUsize, path::Path, process::Command};
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../host/portable");
    let directory = tempfile::tempdir().unwrap();
    let library = directory.path().join("listener.so");
    assert!(
        Command::new("cc")
            .args(["-std=c11", "-shared", "-fPIC", "-I"])
            .arg(fixture.join("include"))
            .arg(fixture.join("tests/session_plugin.c"))
            .arg("-o")
            .arg(&library)
            .status()
            .unwrap()
            .success()
    );
    let path = Arc::new(library.to_str().unwrap().to_owned());
    for rollback in [false, true] {
        let mut e=open(br#"{"library":true,"invoke":[{"interface":"example.session","major":1,"operation":"phase"}]}"#,None).unwrap();
        let registration = json(json!({"resource":"approved","rollback":rollback})).unwrap();
        assert!(e.call("load", &registration).is_err());
        let owner = Arc::downgrade(&path);
        with_test_resource(
            "approved",
            "portable.library",
            NonZeroUsize::new(path.as_ptr().expose_provenance()).unwrap(),
            path.len(),
            path.clone(),
            || {
                e.call("load", &registration).unwrap();
            },
        );
        assert_eq!(owner.strong_count(), 2);
        let plan = call(&mut *e, "prepare", INFO);
        assert_eq!(plan["result"]["Ok"]["stick_deadzone"], 4096);
        assert!(
            e.call("invoke/example.session/1/phase", b"invalid")
                .is_err()
        );
        assert_eq!(
            call(&mut *e, "outcome", &[])["failure"]["reason"],
            "A phase query requires an empty request"
        );
        assert_eq!(e.call("invoke/example.session/1/phase", &[]).unwrap(), [0]);
        assert_eq!(call(&mut *e, "outcome", &[]), Value::Null);
        let event = SessionEvent {
            stream: parse(INFO).unwrap(),
            phase: host::session::Phase::Connected,
        };
        e.call("event", &json(event).unwrap()).unwrap();
        assert_eq!(
            e.call("invoke/example.session/1/phase", &[]).unwrap(),
            [vs::Phase::Connected as u8]
        );
        e.call("cleanup", &[]).unwrap();
        assert_eq!(owner.strong_count(), 1);
    }
}

#[test]
fn desktop_hooks_scope_gamepad_and_release_after_teardown() {
    use host::{
        session::StreamHooks,
        stream::{FeedbackHooks, InputEvent, InputHooks},
    };
    let calls = Arc::new(Mutex::new(Vec::new()));
    let observed = calls.clone();
    let peer = Peer::new(move |m, body| {
        observed.lock().unwrap().push(m.to_owned());
        if m.ends_with("session.input") {
            return Ok(body.to_vec());
        }
        Ok(vec![])
    })
    .prefixed("seat.");
    let mut scope = ProviderScope::new(Logger::stderr("session.desktop"));
    let info = parse(INFO).unwrap();
    let ctx = scope.context();
    preparation_hooks(peer.clone()).application(&info, &ctx);
    let mut hooks = InputHooks::default();
    gamepad_hooks(peer).input(&info, &ctx, &mut hooks, &mut FeedbackHooks::default());
    for event in [
        InputEvent::GamepadArrival { pad: 0 },
        InputEvent::PointerMove { dx: 5, dy: 1 },
    ] {
        hooks
            .run(
                event,
                &mut Decision::default(),
                std::result::Result::is_ok,
                |received, d| {
                    assert_eq!(received, event);
                    d.fulfill(Ok(()))
                },
            )
            .unwrap();
    }
    scope.finish();
    assert_eq!(
        *calls.lock().unwrap(),
        [
            "seat.session.application",
            "seat.session.input",
            "seat.session.application.cleanup"
        ]
    );
}

#[test]
fn application_and_generation_own_distinct_scoped_resources() {
    use host::lifecycle::ResourceReuse;
    use host::logging::{Diagnostic, Level, LogRecord};
    use std::sync::mpsc;
    use std::time::Duration;
    let logger = Logger::new(|_| Ok(()));
    let available = |key: &str| {
        let claim = ResourceReuse::AfterRelease(key.to_owned()).claim(&logger);
        if let Ok(resource) = claim {
            resource.confirm_release();
            true
        } else {
            false
        }
    };
    let (sent, jobs) = mpsc::channel();
    let log = Arc::new(Mutex::new(Vec::new()));
    let captures = log.clone();
    let peer = Peer::new(move |method, input| match method {
        "session.prepare" => fulfilled(json!({})),
        "session.event" => fulfilled(Value::Null),
        "session.application" | "session.stream.install" => {
            let key = if method == "session.application" {
                "session.test.app"
            } else {
                "session.test.stream"
            };
            let info: StreamInfo = parse(input)?;
            assert_eq!(info.generation, 4);
            assert_eq!(service("worker.cancelled", b"")?, b"false");
            service("worker.reserve", &json(json!({"after_release":key}))?)?;
            service(
                "worker.log",
                &json(Diagnostic::Log(LogRecord::new(
                    Level::Info,
                    "Installing session test hooks",
                )))?,
            )?;
            service("worker.defer_cleanup", &json(key)?)?;
            service("worker.spawn_helper", br#"{"name":"session","capacity":1}"#)?;
            service("worker.send.session", key.as_bytes())?;
            Ok(vec![])
        }
        "worker.work.session" => {
            assert_eq!(service("worker.cancelled", b"")?, b"false");
            sent.send(input.to_owned()).unwrap();
            Ok(vec![])
        }
        "worker.cleanup" => {
            assert!(service("worker.cancelled", b"").is_err());
            captures.lock().unwrap().push(parse::<String>(input)?);
            json(())
        }
        "session.application.cleanup" => {
            captures.lock().unwrap().push("retired".to_owned());
            Ok(vec![])
        }
        _ => Err(Error::unsupported()),
    });
    let mut e = open(
        br#"{"application":true,"input":true,"stream_context":true}"#,
        Some(peer),
    )
    .unwrap();
    for (method, key) in [
        ("application", "session.test.app"),
        ("prepare", "session.test.stream"),
    ] {
        e.call(method, INFO).unwrap();
        assert_eq!(
            jobs.recv_timeout(Duration::from_secs(2)).unwrap(),
            key.as_bytes()
        );
        assert!(!available(key));
        assert!(service("worker.cancelled", b"").is_err());
    }
    let event = SessionEvent {
        stream: parse(INFO).unwrap(),
        phase: host::session::Phase::Paused,
    };
    e.call("event", &json(event).unwrap()).unwrap();
    assert!(available("session.test.stream"));
    assert!(!available("session.test.app"));
    assert_eq!(*log.lock().unwrap(), ["session.test.stream"]);
    e.call("cleanup", &[]).unwrap();
    assert!(available("session.test.app"));
    assert_eq!(
        *log.lock().unwrap(),
        ["session.test.stream", "session.test.app", "retired"]
    );
}

#[test]
fn rejected_stream_install_unwinds_before_retry() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let releases = Arc::new(AtomicUsize::new(0));
    let count = releases.clone();
    let peer = Peer::new(move |method, _| match method {
        "session.prepare" => fulfilled(json!({})),
        "session.stream.install" => {
            service(
                "worker.reserve",
                br#"{"after_release":"session.install.retry"}"#,
            )?;
            service("worker.defer_cleanup", br#""session.install.retry""#)?;
            if count.load(Ordering::SeqCst) == 0 {
                return Err(Error::failed("rejected setup"));
            }
            Ok(vec![])
        }
        "worker.cleanup" => {
            count.fetch_add(1, Ordering::SeqCst);
            json(())
        }
        "session.audio/2" => Ok(vec![]),
        _ => Err(Error::unsupported()),
    });
    let cfg = br#"{"stream_context":true,"pipeline":{"audio":true}}"#;
    assert!(open(cfg, None).is_err());
    let mut e = open(cfg, Some(peer)).unwrap();
    let packet = [2, 0, 0, 0, 0, 0, 0, 0, 42];
    assert!(e.call("prepare", INFO).is_err());
    assert_eq!(releases.load(Ordering::SeqCst), 1);
    assert!(e.call("stream.audio", &packet).is_err());
    e.call("prepare", INFO).unwrap();
    assert_eq!(e.call("stream.audio", &packet).unwrap(), [42]);
    drop(e);
    assert_eq!(releases.load(Ordering::SeqCst), 2);
}
