use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

fn call(ep: &mut dyn Endpoint, name: &str, arg: Value) -> Value {
    parse(&ep.call(name, &json(arg).unwrap()).unwrap()).unwrap()
}

fn descriptor() -> Value {
    object!({"owner":"owner.video","descriptor":{"id":"example.video","major":1,"minor":0,"operations":["bitrate"]}})
}
fn grant() -> Value {
    object!({"interface":"example.video","major":1,"operation":"bitrate"})
}
fn bitrate() -> Value {
    object!({"interface":{"id":"example.video","major":1,"min_minor":0},"operation":"bitrate","input":21})
}
fn provider(count: Arc<AtomicUsize>) -> Peer {
    Peer::new(move |method, b| {
        let v: Value = parse(b)?;
        assert_eq!(method, "provider.call");
        assert_eq!(v["caller"], "builtin:stream");
        assert_eq!(v["owner"], "owner.video");
        assert_eq!(v["interface"], "example.video");
        assert_eq!(v["operation"], "bitrate");
        count.fetch_add(1, Ordering::SeqCst);
        if v["input"] == 0 {
            return json(object!({"result":{"Ok":9}}));
        }
        json(
            object!({"result":{"Ok":v["input"].as_i64().unwrap()*2},"decision":{"disposition":"Fulfilled"}}),
        )
    })
}

#[test]
fn builtins_grants_and_outcome_recovery() {
    let count = Arc::new(AtomicUsize::new(0));
    let mut denied = open(
        &json(object!({"caller":"stream","builtins":[descriptor()]})).unwrap(),
        Some(provider(count.clone())),
    )
    .unwrap();
    assert!(
        call(&mut *denied, "service.call", bitrate())
            .get("Err")
            .is_some()
    );
    assert_eq!(count.load(Ordering::SeqCst), 0);
    let grants = object!([grant(),{"interface":"streaming.hooks","major":1,"operation":"compute"}]);
    let mut ep = open(
        &json(object!({"caller":"stream","grants":grants})).unwrap(),
        Some(provider(count.clone())),
    )
    .unwrap();
    let ep = &mut *ep;
    call(ep, "builtin", descriptor());
    call(
        ep,
        "hook",
        object!({"name":"compute","timeout_ms":500,"participants":[grant()]}),
    );
    assert_eq!(
        call(ep, "owner", object!(["example.video", 1])),
        "builtin:owner.video"
    );
    assert_eq!(call(ep, "hook_grants", object!("compute"))[1], grant());
    let mut missing = bitrate();
    missing["input"] = object!(0);
    assert!(call(ep, "service.call", missing).get("Err").is_some());
    assert_eq!(call(ep, "service.call", bitrate()), object!({"Ok":42}));
    let hook = call(
        ep,
        "service.hook.chain",
        object!({"name":"compute","input":4}),
    );
    assert_eq!(hook["Ok"][0]["reply"]["Ok"]["result"]["Ok"], 8, "{hook}");
    let mut raw = bitrate();
    raw["input"] = object!("21");
    assert_eq!(call(ep, "service.invoke_raw", raw), object!({"Ok":"42"}));
    assert!(
        ep.call("service.invoke_raw", &json(bitrate()).unwrap())
            .is_err()
    );
    assert_eq!(count.load(Ordering::SeqCst), 4);
    assert!(
        ep.call("topic", br#"{"name":"late","capacity":1}"#)
            .is_err()
    );
}
#[test]
fn topic_sequence_and_monitor() {
    let grants = object!([
        {"interface":"streaming.events","major":1,"operation":"publish.score"},
        {"interface":"streaming.events","major":1,"operation":"read.score"},
        {"interface":"streaming.session","major":1,"operation":"current"}
    ]);
    let mut ep = open(
        &json(object!({"caller":"stream","grants":grants})).unwrap(),
        None,
    )
    .unwrap();
    let ep = &mut *ep;
    call(ep, "topic", object!({"name":"score","capacity":1}));
    call(ep, "monitor", Value::Null);
    let event = object!({"phase":"preparing","stream":{"session_id":1,"generation":3,"resuming":false,
        "app_id":1,"width":1280,"height":720,"fps":60,"bitrate_bps":4000000,
        "codec":"H264","bit_depth":"Eight","chroma":"Yuv420","hdr_requested":false,"audio":false,
        "audio_duration_ms":5,"controller":false,"haptics_pcm":false}});
    call(ep, "record", event.clone());
    assert_eq!(call(ep, "snapshot", Value::Null)["active"], event);
    assert_eq!(
        call(
            ep,
            "service.call",
            object!({"interface":{"id":"streaming.session","major":1,"min_minor":0},"operation":"current"})
        )["Ok"]["active"],
        event
    );
    for n in [1, 2] {
        assert_eq!(
            call(
                ep,
                "service.topic.publish",
                object!({"name":"score","input":n})
            ),
            object!({"Ok":n})
        );
    }
    let latest = call(ep, "service.topic.latest", object!({"name":"score"}));
    assert_eq!(latest["Ok"]["payload"], 2);
    assert_eq!(latest["Ok"]["publisher"], "builtin:stream");
}
#[test]
fn pinned_graph_confines_builtin_route() {
    let root = tempfile::tempdir().unwrap();
    let graph = root.path().join("graph.json");
    std::fs::write(
        &graph,
        br#"{"providers":[{"interface":"example.video","major":1,"builtin":"owner.video"}]}"#,
    )
    .unwrap();
    let config=json(object!({"database":root.path().join("plugins.db"),"graph":graph,"caller":"stream","grants":[grant()],"builtins":[descriptor()]})).unwrap();
    let mut ep = open(&config, Some(provider(Arc::default()))).unwrap();
    assert!(ep.call("monitor", b"").is_err());
    assert_eq!(
        call(&mut *ep, "service.call", bitrate()),
        object!({"Ok":42})
    );
    drop(ep);
    std::fs::write(
        graph,
        br#"{"providers":[{"interface":"example.other","major":1,"builtin":"owner.video"}]}"#,
    )
    .unwrap();
    assert!(open(&config, Some(provider(Arc::default()))).is_err());
}

#[cfg(target_os = "linux")]
mod signed;

#[test]
fn callback_effect_checks_origin_owner_entry_version_and_all_layers() {
    let mut ep = open(
        &json(object!({"caller":"stream","grants":[grant()],"builtins":[descriptor()]})).unwrap(),
        Some(provider(Arc::default())),
    )
    .unwrap();
    let ep = &mut *ep;
    let check = object!({"owner":"builtin:owner.video","entry":grant(),"target":{"id":"example.status","major":1,"min_minor":0},"operation":"read"});
    let permitted = call(ep, "callback.permits", check.clone());
    assert_eq!(permitted, true);
    let mut changed = check.clone();
    changed["owner"] = object!("builtin:other");
    assert_eq!(call(ep, "callback.permits", changed), false);
    for (path, value) in [
        ("/entry/major", object!(2)),
        ("/target/id", object!("streaming.worker")),
        ("/operation", object!("streaming.settings.set.rate")),
    ] {
        let mut changed = check.clone();
        *changed.pointer_mut(path).unwrap() = value;
        assert_eq!(call(ep, "callback.permits", changed), false, "{path}");
    }
    let mut changed = check.clone();
    changed["min_minor"] = object!(1);
    assert_eq!(call(ep, "callback.permits", changed), false);
    call(
        ep,
        "unavailable",
        object!(["example.video", 1, ["bitrate"]]),
    );
    assert_eq!(call(ep, "callback.permits", check), false);
}
#[test]
fn observer_diagnostics_reject_malformed_input_and_recover_after_lost_sink() {
    let (send, recv) = std::sync::mpsc::channel();
    let peer = Peer::new(move |method, input| {
        assert_eq!(method, "observer.diagnostic");
        send.send(parse::<Value>(input)?).unwrap();
        Err(Error::failed("dropped"))
    });
    let mut ep = open(
        br#"{"observer_sink":true,"share_network":true}"#,
        Some(peer),
    )
    .unwrap();
    let ep = &mut *ep;
    assert_eq!(call(ep, "network.audit", Value::Null), object!([]));
    assert!(
        ep.call(
            "observer.log",
            br#"["fixture.camera",{"level":"Info","message":""}]"#
        )
        .is_err()
    );
    let info = object!({"level":"Info","message":"camera frame ready"});
    call(ep, "observer.log", object!(["fixture.camera", info]));
    call(ep, "observer.flush", Value::Null);
    let diagnostics = call(ep, "observer.diagnostics", Value::Null);
    assert!(
        diagnostics
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["owner"] == "fixture.camera" && v["diagnostic"] == info)
    );
    assert_eq!(recv.recv_timeout(Duration::from_secs(2)).unwrap(), info);
}

#[test]
fn outbound_service_is_bound_to_the_provider_and_the_callback() {
    let args = object!({"interface":{"id":"example.math","major":1,"min_minor":0},"operation":"double","input":21});
    assert!(service("call", &json(&args).unwrap()).is_err());
    for permitted in [false, true] {
        let mut video = descriptor();
        if permitted {
            video["grants"] =
                object!([{"interface":"example.math","major":1,"operation":"double"}]);
        }
        let math = object!({"owner":"owner.math","descriptor":{"id":"example.math","major":1,"minor":0,"operations":["double"]}});
        let config = object!({"caller":"stream","grants":[grant()],"builtins":[video,math]});
        let next = json(&args).unwrap();
        let peer = Peer::new(move |method, input| {
            assert_eq!(method, "provider.call");
            let call: Value = parse(input)?;
            let result = if call["owner"] == "owner.video" {
                assert_eq!(call["caller"], "builtin:stream");
                let response: Value = parse(&service("call", &next)?)?;
                if permitted {
                    assert_eq!(response, object!({"Ok":42}));
                    response
                } else {
                    assert!(response.get("Err").is_some());
                    object!({"Ok":0})
                }
            } else {
                assert_eq!(call["caller"], "builtin:owner.video");
                object!({"Ok":call["input"].as_i64().unwrap()*2})
            };
            json(object!({"decision":{"disposition":"Fulfilled"},"result":result}))
        });
        let mut ep = open(&json(config).unwrap(), Some(peer)).unwrap();
        let reply = call(&mut *ep, "service.default", object!(["call", bitrate()]));
        assert_eq!(reply, object!({"Ok":if permitted {42} else {0}}));
    }
}

#[test]
fn shared_graph_retains_bindings_and_rejects_new_authority() {
    let mut ep = open(
        &json(object!({"caller":"stream","grants":[grant()],"builtins":[descriptor()]})).unwrap(),
        Some(provider(Arc::default())),
    )
    .unwrap();
    assert!(ep.share("graph").is_err());
    ep.call("activate", b"").unwrap();
    let graph = ep.share("graph").unwrap();
    drop(ep);
    let mut client = with_shared(&[graph], || {
        assert!(open(br#"{"caller":"someone.else"}"#, None).is_err());
        assert!(open(br#"{"grants":[]}"#, None).is_err());
        open(b"{}", None).unwrap()
    });
    assert!(client.call("monitor", b"").is_err());
    assert!(client.call("observer.diagnostics", b"").is_err());
    assert_eq!(
        call(&mut *client, "service.call", bitrate()),
        object!({"Ok":42})
    );
}

#[test]
fn network_and_settings_have_one_source_each() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("settings.db");
    let db = Manager::open(&path).unwrap().database().clone();
    let audit = Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap()));
    let host = NetworkHost::new(audit.clone(), Arc::new(StderrEmergencyLog));
    let manager = Shared::new(Manager::new(db.clone()));
    with_shared(&[manager.clone(), Shared::new(db.clone())], || {
        assert!(open(b"{}", None).is_err())
    });
    with_shared(&[manager], || assert!(open(b"{}", None).is_ok()));
    let owners = [
        Shared::new(db),
        Shared::new(crate::network::Authority { host, audit }),
    ];
    let mut endpoint = with_shared(&owners, || {
        assert!(open(&json(object!({"database":path})).unwrap(), None).is_err());
        open(b"{}", None).unwrap()
    });
    assert_eq!(
        call(&mut *endpoint, "network.audit", Value::Null),
        object!([])
    );
}

#[test]
fn forwarding_to_session_hooks_cannot_invent_a_caller_or_grants() {
    let name = host::session::PREPARE.name();
    let hook = object!({"interface":"streaming.hooks","major":1,"operation":name});
    for (caller, grants, allowed) in [
        ("stream", object!([hook, grant()]), false),
        ("moonlight", object!([hook]), false),
        ("moonlight", object!([grant()]), false),
        ("moonlight", object!([hook, grant()]), true),
    ] {
        let mut ep = open(
            &json(object!({"caller":caller,"grants":grants,"builtins":[descriptor()]})).unwrap(),
            Some(provider(Arc::default())),
        )
        .unwrap();
        call(
            &mut *ep,
            "hook",
            object!({"name":name,"timeout_ms":500,"participants":[grant()]}),
        );
        ep.call("activate", b"").unwrap();
        with_shared(&[ep.share("graph").unwrap()], || {
            assert_eq!(shared::<Graph>().unwrap().session_hooks().is_ok(), allowed);
        });
    }
}

#[test]
fn provider_context_reaches_direct_and_operator_selected_builtins() {
    for pinned in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let mut builtin = descriptor();
        builtin["init"] = object!(true);
        let mut config = object!({"caller":"stream","grants":[grant()],"builtins":[builtin]});
        if pinned {
            let graph = root.path().join("graph.json");
            std::fs::write(&graph,br#"{"providers":[{"interface":"example.video","major":1,"builtin":"owner.video"}]}"#).unwrap();
            config["database"] = object!(root.path().join("plugins.db"));
            config["graph"] = object!(graph);
        }

        let (tx, rx) = std::sync::mpsc::channel();
        let peer = Peer::new(move |method, input| match method {
            "owner.video.worker.run" => {
                assert_eq!(parse::<Value>(input)?["id"], "example.video");
                assert_eq!(service("worker.cancelled", b"")?, b"false");
                let key = if pinned {
                    "broker.lifecycle.graph"
                } else {
                    "broker.lifecycle.direct"
                };
                service("worker.reserve", &json(object!({"after_release":key}))?)?;
                service("worker.defer_cleanup", br#""initialized""#)?;
                assert!(service("call", &json(bitrate())?).is_err());
                tx.send("start").unwrap();
                json(())
            }
            "provider.call" => {
                assert_eq!(parse::<Value>(input)?["owner"], "owner.video");
                assert_eq!(service("worker.cancelled", b"")?, b"false");
                service("worker.defer_cleanup", br#""served""#)?;
                service("worker.spawn_helper", br#"{"name":"jobs","capacity":1}"#)?;
                service("worker.send.jobs", b"\xff\x00")?;
                json(object!({"decision":{"disposition":"Fulfilled"},"result":{"Ok":42}}))
            }
            "owner.video.worker.work.jobs" => {
                assert_eq!(input, b"\xff\x00");
                assert_eq!(service("worker.cancelled", b"")?, b"false");
                assert!(service("worker.reserve", br#""independent""#).is_err());
                assert!(service("call", &json(bitrate())?).is_err());
                tx.send("job").unwrap();
                json(())
            }
            "owner.video.worker.cleanup" => {
                assert!(service("worker.cancelled", b"").is_err());
                tx.send(match parse::<String>(input)?.as_str() {
                    "initialized" => "initialized",
                    "served" => "served",
                    _ => panic!("unknown cleanup label"),
                })
                .unwrap();
                json(())
            }
            other => panic!("unexpected callback {other}"),
        });
        let mut ep = open(&json(config).unwrap(), Some(peer)).unwrap();
        let event = || rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(event(), "start");
        assert_eq!(
            call(&mut *ep, "service.call", bitrate()),
            object!({"Ok":42})
        );
        assert_eq!(event(), "job");
        assert!(service("worker.cancelled", b"").is_err());
        drop(ep);
        let mut cleanup = [event(), event()];
        cleanup.sort();
        assert_eq!(cleanup, ["initialized", "served"]);
    }
}

#[test]
fn rejected_provider_init_runs_cleanup_without_publishing_a_router() {
    let (tx, rx) = std::sync::mpsc::channel();
    let peer = Peer::new(move |method, input| match method {
        "owner.video.worker.run" => {
            service("worker.defer_cleanup", br#""partial""#)?;
            json(false)
        }
        "owner.video.worker.cleanup" => {
            assert_eq!(input, br#""partial""#);
            tx.send(()).unwrap();
            json(())
        }
        other => panic!("unexpected callback {other}"),
    });
    let mut builtin = descriptor();
    builtin["init"] = object!(true);
    let mut ep = open(b"{}", Some(peer)).unwrap();
    assert!(ep.call("builtin", &json(builtin).unwrap()).is_err());
    assert_eq!(
        call(&mut *ep, "owner", object!(["example.video", 1])),
        Value::Null
    );
    rx.recv_timeout(Duration::from_secs(3)).unwrap();
}
