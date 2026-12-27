use super::*;

#[test]
fn collector_and_playback_limits_are_strict() {
    let result = collect(Reply::Collect(3), |p| unsafe {
        assert_eq!(write(p, ptr::null(), 0), 0);
        assert_eq!(write(p, b"x".as_ptr(), 1), 0);
        assert_eq!(write(p, b"abc".as_ptr(), 3), -1);
        assert_eq!(write(p, b"x".as_ptr(), 1), -1);
        0
    });
    assert!(result.is_err());
    assert!(collect(Reply::Collect(1), |p| unsafe { write(p, ptr::null(), 1) }).is_err());
    assert!(description(br#"{"video":null}"#).is_ok());
    for invalid in [
        obj!({}),
        obj!({"video":{"width":1280,"height":720,"fps":60,"profile":"h264-hdr"}}),
        obj!({"video":{"width":1280,"height":720,"fps":0,"profile":"h264"}}),
        obj!({"video":{"width":4096,"height":2160,"fps":60,"profile":"hevc10-hdr"}}),
        obj!({"video":{"width":1280,"height":720,"fps":60,"profile":"unsupported"}}),
    ] {
        assert!(description(&json(invalid).unwrap()).is_err());
    }
    for command in ["authorize", "authorize\0", "Authorize", "ui-authorize"] {
        assert!(host_limit(command).is_err());
    }
}

#[test]
fn streamed_write_failure_is_sticky() {
    let declined = Peer::new(|method, data| {
        assert_eq!(method, "native.host.write");
        assert_eq!(data, b"first");
        json(false)
    });
    let result = collect(Reply::Forward(&declined), |p| unsafe {
        assert_eq!(write(p, b"first".as_ptr(), 5), -1);
        assert_eq!(write(p, b"second".as_ptr(), 6), -1);
        0
    });
    assert!(result.is_err());
}

#[test]
fn io_rejects_cancelled_or_malformed_callbacks() {
    let output = Output {
        picture: Picture {
            enabled: true,
            packet_map: false,
            hdr: false,
        },
        peer: Peer::new(|name, _| match name {
            "native.stream.stopped" => json(true),
            "native.stream.audio_clock" => {
                json(obj!({"position":7,"time_us":0,"rate":1,"discontinuity":0}))
            }
            _ => panic!("unexpected callback"),
        }),
    };
    let io = output.table();
    let mut clock = Clock {
        position: 42,
        ..Default::default()
    };
    let pulse = LocalFeedback {
        low: 1,
        high: 2,
        duration_ms: 7,
    };
    unsafe {
        assert_eq!((io.stopped)(io.context), 1);
        assert_eq!((io.audio_clock)(io.context, &mut clock), 0);
        assert_eq!(clock.position, 42);
        assert_eq!((io.video)(io.context, b"a".as_ptr(), 1, 1, 1, 1), -1);
        assert_eq!((io.feedback)(io.context, &pulse), -1);
        let short = [1u32, 8];
        assert_eq!((io.video_frame)(io.context, short.as_ptr().cast()), -1);
        assert_eq!(
            (io.submit)(io.context, c"audio-output".as_ptr(), short.as_ptr().cast()),
            -1
        );
    }
}

#[cfg(target_os = "linux")]
mod package {
    use super::*;
    use serde_json::Value;
    use std::{fs, path::Path, process::Command, sync::Arc};

    const REQUEST: &[u8] = br#"{"address":"test","app":"opaque/id"}"#;
    const HOST: &[u8] = br#"{"contract":"host-provider/1"}"#;
    const WORKER: &[u8] = br#"{"stream":true}"#;
    type Observed = Arc<Mutex<Vec<String>>>;

    fn package(root: &Path) -> Vec<u8> {
        fs::create_dir(root.join("state")).unwrap();
        for role in ["host-provider", "session-provider"] {
            let id = format!("core.{role}.example");
            let contract = format!("{role}/1");
            fs::write(
                root.join(format!("{role}.json")),
                json(obj!({
                    "contract":contract,"id":id,"name":role,"version":"1.0.0"
                }))
                .unwrap(),
            )
            .unwrap();
            let mut cc = Command::new("cc");
            cc.current_dir(env!("CARGO_MANIFEST_DIR"))
                .args([
                    "-std=c11",
                    "-shared",
                    "-fPIC",
                    "-Wall",
                    "-Wextra",
                    "-Werror",
                    "-pedantic",
                    "-I../client/include",
                    "src/native/media/stream/provider.c",
                ])
                .arg(format!("-DROLE=\"{role}\""))
                .arg(format!(
                    "-DTEST_LOG={}",
                    serde_json::to_string(&root.join("trace")).unwrap()
                ));
            if role == "host-provider" {
                cc.arg("-DHOST");
            }
            assert!(
                cc.arg("-o")
                    .arg(root.join(format!("{id}.so")))
                    .status()
                    .unwrap()
                    .success()
            );
        }
        json(obj!({"id":"org.example.viewer","version":"1.0.0",
                   "private_data":root.join("state"),"bundled_plugins":root}))
        .unwrap()
    }

    fn peer(seen: &Observed, trusted: bool) -> Peer {
        let seen = seen.clone();
        Peer::new(move |name, input| {
            assert!(!input.windows(6).any(|w| w == [0, 255, b'a', 10, b'b', 0]));
            seen.lock().unwrap().push(name.to_string());
            match name {
                "native.authorize" => {
                    let value: Value = parse(input)?;
                    let contract = value["contract"].as_str().unwrap();
                    assert!(matches!(contract, "host-provider/1" | "session-provider/1"));
                    assert!(value.get("address").is_none());
                    json(trusted || contract == "host-provider/1")
                }
                "native.host.write" => {
                    assert!(input == b"fo" || input == b"und");
                    assert_eq!(view("payload", "bytes")?.1, input.len());
                    json(true)
                }
                "native.stream.stopped" => json(false),
                "native.stream.discontinuity" => Ok(vec![]),
                "native.stream.audio_clock" => {
                    let stamp: u64 = parse(input)?;
                    json(obj!({"position":45,"rate":48000,"time_us":stamp,"discontinuity":9}))
                }
                "native.stream.feedback" => {
                    assert_eq!(parse::<[u16; 3]>(input)?, [1, 2, 250]);
                    json(true)
                }
                "native.stream.video"
                | "native.stream.frame"
                | "native.stream.audio"
                | "native.stream.data" => {
                    let lf = input.iter().position(|b| *b == b'\n').unwrap();
                    let header: Value = parse(&input[..lf])?;
                    let bytes = &input[lf + 1..];
                    let (address, n) = view("payload", "bytes")?;
                    assert_eq!(n, bytes.len());
                    assert_eq!(
                        unsafe {
                            std::slice::from_raw_parts(
                                ptr::with_exposed_provenance::<u8>(address.get()),
                                n,
                            )
                        },
                        bytes
                    );
                    if !matches!(header["event"].as_str(), Some("begin" | "end")) {
                        assert_eq!(bytes, [1, 0, 3, 4]);
                    } else {
                        assert!(bytes.is_empty());
                    }
                    match name {
                        "native.stream.video" => {
                            assert_eq!(
                                header,
                                obj!({"sequence":23,"source_us":444,"independent":true})
                            );
                            json(1)
                        }
                        "native.stream.frame" => {
                            assert_eq!(header["rtp"], 123);
                            assert_eq!(header["sequence"], 42);
                            assert_eq!(header["flags"], 3);
                            assert_eq!(header["source_us"], 1001);
                            assert_eq!(header["capture_host_us"], 901);
                            assert_eq!(header["critical_packets"], 1);
                            assert_eq!(
                                header["packets"],
                                obj!([{"size":2,"flags":2},{"size":2,"flags":1}])
                            );
                            json(0)
                        }
                        "native.stream.audio" => {
                            assert_eq!(header["encoding"], "pcm_s16le");
                            assert_eq!(header["channels"], 2);
                            assert_eq!(header["frame_bytes"], 4);
                            json(0)
                        }
                        _ => {
                            assert_eq!(header["descriptor"], "{ }");
                            assert_eq!(header["offset"], 2);
                            assert_eq!(header["record_bytes"], 6);
                            json(1)
                        }
                    }
                }
                _ => Err(Error::unsupported()),
            }
        })
    }

    fn host(config: &[u8], seen: &Observed, trusted: bool) -> Box<dyn Endpoint> {
        let mut n = open(config, Some(peer(seen, trusted))).unwrap();
        assert_eq!(n.call("media.open", HOST).unwrap(), b"1");
        n
    }

    #[test]
    fn transfers_once_and_preserves_callback_data_until_stop() {
        let root = tempfile::tempdir().unwrap();
        let config = package(root.path());
        let source = Observed::default();
        let mut n = host(&config, &source, true);
        assert_eq!(
            n.call("media.host.call", br#"["discover",[]]"#).unwrap(),
            b"found"
        );
        assert!(n.call("media.host.call", br#"["authorize",[]]"#).is_err());
        assert!(n.call("media.host.write", br#"["authorize",[]]"#).is_err());
        assert!(
            n.call("media.host.write", br#"["discover",[]]"#)
                .unwrap()
                .is_empty()
        );
        assert!(n.share("stream").is_err());
        assert!(n.call("media.host.authorize", b"[]").is_err());
        let plan: Value = parse(&n.call("media.host.authorize", REQUEST).unwrap()).unwrap();
        assert_eq!(
            plan,
            obj!({"video":{"width":1280,"height":720,"fps":60,
            "profile":"pyrowave10-hdr"},"contacts":true})
        );
        assert!(n.call("media.host.authorize", REQUEST).is_err());
        let grant = n.share("stream").unwrap();
        assert!(n.share("stream").is_err());
        assert!(n.call("media.stream.start", b"").is_err());
        drop(n);
        assert_eq!(
            source.lock().unwrap().as_slice(),
            [
                "native.authorize",
                "native.host.write",
                "native.host.write",
                "native.authorize"
            ]
        );
        let worker_seen = Observed::default();
        let events = worker_seen.clone();
        std::thread::spawn(move || {
            let open_worker =
                |peer| with_shared(std::slice::from_ref(&grant), || open(WORKER, peer));
            assert!(open_worker(None).is_err());
            let mut w = open_worker(Some(peer(&events, true))).unwrap();
            assert!(open_worker(Some(peer(&events, true))).is_err());
            assert!(w.share("stream").is_err());
            drop(grant);
            assert!(w.call("media.stream.pump", b"0").is_err());
            assert!(w.call("media.host.call", br#"["discover",[]]"#).is_err());
            assert!(parse::<u64>(&w.call("media.stream.now_us", b"").unwrap()).unwrap() > 0);
            w.call("media.stream.start", b"").unwrap();
            assert!(w.call("media.stream.start", b"").is_err());
            assert_eq!(w.call("media.stream.pump", b"0").unwrap(), b"0");
            assert_eq!(w.call("media.stream.pump", b"2").unwrap(), b"2");
            assert!(w.call("media.stream.event", b"{}").is_err());
            w.call("media.stream.event", br#"{"kind":"refresh"}"#)
                .unwrap();
            assert_eq!(w.call("media.stream.pump", b"1").unwrap(), b"1");
            assert!(w.call("media.stream.pump", b"2").is_err());
            w.call("media.stream.stop", b"").unwrap();
            assert!(w.call("media.stream.stop", b"").is_err());
        })
        .join()
        .unwrap();
        let events = worker_seen.lock().unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|ev| ev.as_str() != "native.stream.stopped")
                .map(String::as_str)
                .collect::<Vec<_>>(),
            [
                "native.stream.video",
                "native.stream.frame",
                "native.stream.audio",
                "native.stream.audio",
                "native.stream.audio",
                "native.stream.data",
                "native.stream.feedback",
                "native.stream.audio_clock",
                "native.stream.discontinuity",
                "native.stream.discontinuity"
            ]
        );
        let trace = fs::read_to_string(root.path().join("trace")).unwrap();
        assert_eq!(
            trace.lines().collect::<Vec<_>>(),
            [
                "host-provider-open",
                "host-provider-discover",
                "host-provider-discover",
                "host-provider-authorize",
                "session-provider-open",
                "session-provider-negotiate",
                "host-provider-close",
                "session-provider-start",
                "session-provider-pump",
                "session-provider-pump",
                "session-provider-event",
                "session-provider-pump",
                "session-provider-stop",
                "session-provider-close",
            ]
        );
    }

    #[test]
    fn only_one_worker_can_claim_a_session_even_when_cancelled() {
        use std::sync::Barrier;
        let root = tempfile::tempdir().unwrap();
        let config = package(root.path());
        let mut n = host(&config, &Observed::default(), true);
        n.call("media.host.authorize", REQUEST).unwrap();
        let grant = n.share("stream").unwrap();
        drop(n);

        let ready = Barrier::new(4);
        let attempt = || -> u32 {
            let cancelled = Peer::new(|name, _| {
                assert_eq!(name, "native.stream.stopped");
                json(true)
            });
            ready.wait();
            let worker = with_shared(std::slice::from_ref(&grant), || {
                open(WORKER, Some(cancelled))
            });
            match worker {
                Ok(mut worker) => {
                    assert!(worker.call("media.stream.start", &[]).is_err());
                    assert!(worker.call("media.stream.start", &[]).is_err());
                    1
                }
                Err(e) => {
                    assert_eq!(e.message, "stream grant already consumed");
                    0
                }
            }
        };
        std::thread::scope(|scope| {
            let workers = (0..4).map(|_| scope.spawn(attempt)).collect::<Vec<_>>();
            assert_eq!(
                workers.into_iter().map(|w| w.join().unwrap()).sum::<u32>(),
                1
            );
        });
        let trace = fs::read_to_string(root.path().join("trace")).unwrap();
        assert_eq!(trace.matches("session-provider-close").count(), 1);
        assert!(!trace.contains("session-provider-start"));
        assert!(!trace.contains("session-provider-stop"));
    }

    #[test]
    fn decline_or_failure_retires_instances_in_order() {
        let root = tempfile::tempdir().unwrap();
        let config = package(root.path());
        let trace = root.path().join("trace");
        let seen = Observed::default();
        let mut n = host(&config, &seen, false);
        assert!(n.call("media.host.authorize", REQUEST).is_err());
        drop(n);
        assert_eq!(
            fs::read_to_string(&trace).unwrap(),
            "host-provider-open\nhost-provider-close\n"
        );
        for case in [
            "deny",
            "decline",
            "invalid",
            "fail_start",
            "pump",
            "event",
            "drop",
            "grant",
        ] {
            fs::write(&trace, "").unwrap();
            let mut n = host(&config, &seen, true);
            let response = n.call("media.host.authorize", &json(obj!({"case":case})).unwrap());
            if matches!(case, "deny" | "decline" | "invalid") {
                let e = response.unwrap_err();
                assert!(!e.message.contains("private"));
                assert!(n.share("stream").is_err());
            } else {
                response.unwrap();
                if case == "grant" {
                    drop(n.share("stream").unwrap());
                } else {
                    let start = n.call("media.stream.start", b"");
                    if case == "fail_start" {
                        assert!(start.is_err());
                    } else {
                        start.unwrap();
                        assert!(n.share("stream").is_err());
                        match case {
                            "pump" => assert!(n.call("media.stream.pump", b"3").is_err()),
                            "event" => assert!(
                                n.call("media.stream.event", br#"{"kind":"decline"}"#)
                                    .is_err()
                            ),
                            "drop" => (),
                            _ => unreachable!(),
                        }
                    }
                }
            }
            assert!(n.call("media.host.authorize", REQUEST).is_err());
            drop(n);
            let markers = fs::read_to_string(&trace).unwrap();
            assert_eq!(markers.matches("host-provider-authorize").count(), 1);
            assert_eq!(
                markers.matches("session-provider-close").count(),
                usize::from(case != "deny")
            );
            let started = matches!(case, "pump" | "event" | "drop");
            assert_eq!(
                markers.matches("session-provider-stop").count(),
                usize::from(started)
            );
            if started {
                assert!(markers.ends_with(
                    "session-provider-stop\nsession-provider-close\nhost-provider-close\n"
                ));
            }
        }
    }
}
