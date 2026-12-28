use super::*;
use serde_json::Value;

#[test]
fn source_is_schema_validated_and_frozen() {
    let mut e = open(b"{}", None).unwrap();
    assert_eq!(
        e.call("schema", &[]).unwrap(),
        json(engine::schema()).unwrap()
    );
    assert_eq!(
        e.call("capture.schema", &[]).unwrap(),
        json(settings::schema()).unwrap()
    );
    assert_eq!(
        e.call("capture.driver", &[]).unwrap(),
        json(settings::driver_dependency()).unwrap()
    );
    assert_eq!(
        parse::<Value>(&e.call("capture.source", &[]).unwrap()).unwrap(),
        object!({"card":null,"connector":1})
    );
    #[cfg(not(windows))]
    assert_eq!(e.call("windows.prepare", b"{}").unwrap_err().code, 3);
    #[cfg(not(target_os = "macos"))]
    assert_eq!(e.call("macos.select", b"5").unwrap_err().code, 3);
    assert!(e.call("capture.source", br#"{"connector":4}"#).is_err());
    for values in [
        object!({"connector":0}),
        object!({"card":-2}),
        object!({"card":1048576}),
        object!({"path":"/tmp"}),
    ] {
        assert!(
            open(
                &json(object!({"source":{"revision":1,"values":values}})).unwrap(),
                None
            )
            .is_err()
        );
    }
}

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
#[test]
fn idle_reporter_does_not_keep_the_host_registered_after_close() {
    use std::sync::{Arc, Barrier, mpsc};
    use std::time::Duration;

    let registration = Arc::new(());
    let weak = Arc::downgrade(&registration);
    let (started, running) = mpsc::channel();
    let finish = Arc::new(Barrier::new(2));
    let wait = finish.clone();
    let peer = Peer::new(move |name, _| {
        assert_eq!(name, "display.diagnostic");
        let _pin = &registration;
        started.send(()).unwrap();
        wait.wait();
        Ok(Vec::new())
    });
    let gate = Gate::new(Some(peer), true, false).unwrap();
    let idle = gate.display_log.clone();
    let active = idle.clone();
    let worker = std::thread::spawn(move || active.info("placement started"));
    running.recv_timeout(Duration::from_secs(5)).unwrap();
    drop(gate);
    assert!(weak.upgrade().is_some());
    finish.wait();
    worker.join().unwrap().unwrap();
    assert!(weak.upgrade().is_none());
    drop(idle);
}

#[cfg(target_os = "linux")]
mod linux_tests {
    use super::*;
    use host::{
        lifecycle::CleanupResult,
        logging::{FailureAction, Warning},
        outcome::{
            Decision,
            contract::{self, Effect, Scenario},
        },
        stream::{CaptureProvider, ProviderResult},
    };
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    };
    use streaming_host_virtual_screen::{FrameColor, FramePlane, VirtualFrame};

    const EXISTING: &[u8] =
        br#"{"manage":false,"exclusive":false,"width":1600,"height":900,"refresh_millihz":59940}"#;

    #[test]
    fn broker_requires_a_dedicated_process_and_owned_handles() {
        use crate::resources::with_test_resource;
        use std::{num::NonZeroUsize, os::fd::AsRawFd};

        let method = "capture.serve";
        let authorize = Peer::new(|name, input| {
            assert_eq!(name, "display.authorize");
            assert_eq!(
                parse::<Value>(input)?,
                object!({"method":"capture.serve","source":"service_manager","request":null})
            );
            json(true)
        });
        let mut app = open(b"{}", Some(authorize.clone())).unwrap();
        assert_eq!(app.call(method, b"").unwrap_err().code, 3);
        let config = br#"{"process":"capture_broker"}"#;
        let mut service = open(config, Some(authorize)).unwrap();
        assert_eq!(service.call("capture.open", b"").unwrap_err().code, 3);
        assert_eq!(service.call(method, b"").unwrap_err().code, 1);

        // Non-socket test files cannot reach a grant, output or device. The
        // underlying service still enforces its process and transport checks.
        let socket = std::fs::File::open("/dev/null").unwrap();
        let stop = std::fs::File::open("/dev/null").unwrap();
        let addr = |f: &std::fs::File| NonZeroUsize::new(f.as_raw_fd() as usize + 1).unwrap();
        with_test_resource(
            "capture.socket",
            "virtual-screen.socket",
            addr(&socket),
            0,
            (),
            || {
                for (kind, fd, len, status) in [
                    ("bytes", addr(&stop), 0, 1),
                    ("virtual-screen.stop", addr(&socket), 0, 1),
                    ("virtual-screen.stop", addr(&stop), 1, 1),
                    ("virtual-screen.stop", addr(&stop), 0, 2),
                ] {
                    with_test_resource("capture.stop", kind, fd, len, (), || {
                        assert_eq!(service.call(method, b"").unwrap_err().code, status);
                    });
                }
            },
        );
        drop(service);
        socket.metadata().unwrap();
        stop.metadata().unwrap();
    }

    #[test]
    fn denied_requests_never_reach_display_helpers() {
        let mut no_host = open(b"{}", None).unwrap();
        assert!(no_host.call("prepare", EXISTING).is_err());
        assert!(no_host.call("capture.open", &[]).is_err());
        let host = Peer::new(|method, input| {
            assert_eq!(method, "display.authorize");
            let data: Value = parse(input)?;
            assert_eq!(data["source"], object!({"card":4,"connector":7}));
            if data["method"] == "prepare_monitor" {
                assert_eq!(data["request"]["manage"], true);
                assert_eq!(data["request"]["exclusive"], false);
                assert_eq!(data["request"]["hdr"], true);
            }
            Ok(b"true ".to_vec())
        });
        let mut e = open(
            br#"{"source":{"revision":4,"values":{"card":4,"connector":7}}}"#,
            Some(host),
        )
        .unwrap();
        for (method, input) in [
            (
                "prepare_monitor",
                br#"{"width":640,"height":480,"refresh_millihz":30000,"hdr":true}"#.as_slice(),
            ),
            ("placement.begin", &[]),
            ("placement.group_identity", b"1"),
            ("capture.open", &[]),
        ] {
            assert_eq!(
                e.call(method, input).unwrap_err().message,
                "display operation denied by host"
            );
        }
        assert!(e.call("placement.arm", &[]).is_err());
        assert!(
            e.call(
                "placement.watch",
                br#"{"pid":2,"steam_id":"bad","track_descendants":false}"#
            )
            .is_err()
        );
        assert!(e.call("capture.open", br#"{"connector":2}"#).is_err());
        assert!(e.call("prepare_monitor", EXISTING).is_err());
    }

    #[test]
    fn cancellation_existing_session_and_retirement() {
        let first = AtomicBool::new(true);
        let host = Peer::new(move |method, input| match method {
            "display.authorize" => {
                let grant: Value = parse(input)?;
                if grant["method"] == "prepare" {
                    assert_eq!(grant["request"]["manage"], false);
                    assert_eq!(grant["request"]["hdr"], false);
                }
                json(true)
            }
            "display.cancelled" => json(first.swap(false, SeqCst)),
            "display.diagnostic" => Err(Error::failed("dropped")),
            _ => panic!("unexpected callback"),
        });
        let mut e=open(br#"{"source":{"revision":7,"values":{"connector":2147483600}},"diagnostics":true,"watch_cancel":true}"#,Some(host)).unwrap();
        assert!(
            e.call("prepare", EXISTING)
                .unwrap_err()
                .message
                .contains("cancelled")
        );
        assert!(e.call("status", &[]).is_err());
        // manage=false reserves a fixture name without opening a control socket.
        let status = e.call("prepare", EXISTING).unwrap();
        let summary: Value = parse(&status).unwrap();
        assert_eq!(summary["route"], "existing");
        assert_eq!(summary["decision"]["disposition"], "Fulfilled");
        for key in [
            "owned_extension",
            "owns_sdr",
            "used_layout_fallback",
            "used_refresh_fallback",
        ] {
            assert_eq!(summary[key], false);
        }
        assert_eq!(status, e.call("status", &[]).unwrap());
        assert!(e.call("prepare", EXISTING).is_err());
        assert!(e.call("request_sdr_repair", &[]).is_err());
        assert_eq!(e.call("monitor_ready", &[]).unwrap(), b"false");
        // A zero budget expires at the SDK's pre-spawn check.
        assert!(e.call("placement.begin_before", b"0").is_err());
        e.call("retire", &[]).unwrap();
        assert!(e.call("status", &[]).is_err());
        e.call("prepare_hdr", EXISTING).unwrap();
        e.call("retire", &[]).unwrap();
        e.call("retire", &[]).unwrap();
    }

    #[test]
    fn placement_fences_recycled_processes_and_stops_the_helper() {
        use std::{
            env, fs,
            io::Write,
            os::unix::{fs::OpenOptionsExt, process::CommandExt},
            process::Command,
            sync::mpsc,
            time::Duration,
        };
        // Give this child its own process group and only the fixture in PATH.
        // The parent test runner keeps its original environment throughout.
        const CHILD: &str = "STREAMING_ABI_PLACEMENT_FIXTURE";
        const HELPER: &str = r#"#!/bin/sh
echo READY
while IFS= read -r message; do
    echo "$message" >> events
    case "$message" in
        '{"arm":true}') echo ARMED ;;
        '{"stop":true}') exit 0 ;;
    esac
done
"#;
        let Some(dir) = env::var_os(CHILD) else {
            let temp = tempfile::tempdir().unwrap();
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o700)
                .open(temp.path().join("python3"))
                .unwrap()
                .write_all(HELPER.as_bytes())
                .unwrap();
            let name = std::thread::current().name().unwrap().to_owned();
            let child = Command::new(env::current_exe().unwrap())
                .args(["--exact", &name, "--nocapture"])
                .process_group(0)
                .current_dir(temp.path())
                .env_clear()
                .env(CHILD, temp.path())
                .env("PATH", temp.path())
                .output()
                .unwrap();
            assert!(
                child.status.success()
                    && String::from_utf8_lossy(&child.stdout).contains("1 passed"),
                "{child:?}"
            );
            return;
        };
        assert_eq!(env::var_os("PATH"), Some(dir));
        assert_eq!(fs::read_to_string("python3").unwrap(), HELPER);
        let (send, diag) = mpsc::channel();
        let host = Peer::new(move |method, data| match method {
            "display.authorize" => json(
                parse::<Value>(data)?["method"]
                    .as_str()
                    .unwrap()
                    .starts_with("placement."),
            ),
            "display.diagnostic" => {
                send.send(parse::<Value>(data)?).unwrap();
                Err(Error::failed("dropped"))
            }
            _ => panic!("unexpected callback {method}"),
        });
        let mut e = open(
            br#"{"source":{"revision":1,"values":{"connector":2147483614}},"diagnostics":true}"#,
            Some(host),
        )
        .unwrap();
        let pid = std::process::id();
        let (leader, ticks): (u32, u64) = parse(
            &e.call("placement.group_identity", &json(pid).unwrap())
                .unwrap(),
        )
        .unwrap();
        assert_eq!(leader, pid);
        e.call("placement.begin", &[]).unwrap();
        e.call("placement.arm", &[]).unwrap();
        assert!(e.call("placement.watch", b"{").is_err());
        assert!(
            e.call("placement.watch", b"{}")
                .unwrap_err()
                .message
                .contains("out of order")
        );
        diag.recv_timeout(Duration::from_secs(4)).unwrap();
        for generation in [ticks + 1, ticks] {
            e.call("placement.begin", &[]).unwrap();
            e.call("placement.arm", &[]).unwrap();
            let request =
                json(object!({"pid":pid,"track_descendants":true,"group":[pid,generation]}))
                    .unwrap();
            let result = e.call("placement.watch", &request);
            if generation != ticks {
                assert!(result.unwrap_err().message.contains("generation changed"));
            } else {
                result.unwrap();
                e.call("placement.stop", &[]).unwrap();
            }
            // No compositor runs. The SDK reports one unconfirmed move at EOF.
            let event = diag.recv_timeout(Duration::from_secs(4)).unwrap();
            assert_eq!(event["record"]["operation"], "display_engine.place_window");
        }
        let events: Vec<Value> = fs::read_to_string("events")
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(events.len(), 7);
        for i in [0, 2, 4] {
            assert_eq!(events[i], object!({"arm":true}));
        }
        for i in [1, 3, 6] {
            assert_eq!(events[i], object!({"stop":true}));
        }
        assert_eq!(events[5]["group"], object!([pid, ticks]));
        assert_eq!(events[5]["pid"], pid);
    }

    struct Fixture(Scenario, Arc<AtomicUsize>);
    impl CaptureProvider for Fixture {
        type Frame = VirtualFrame;
        fn cleanup(&mut self) -> CleanupResult {
            self.1.fetch_add(1, SeqCst);
            Ok(())
        }
        fn capture(&mut self, d: &mut Decision) -> ProviderResult<Option<VirtualFrame>> {
            use Scenario::*;
            let explained = |action| {
                Decision::with_explanation(
                    Warning::new("Virtual capture", "Test source", "Use an alternate surface")
                        .for_operation("virtual_screen.capture", action)
                        .with_audit_id(18),
                )
            };
            *d = match self.0 {
                Idle => return Ok(d.fulfill(None)),
                Fulfilled | Recovery => Decision::fulfilled(),
                ExplainedFallback => explained(FailureAction::UseFallback),
                Failed => {
                    *d = explained(FailureAction::FailOperation);
                    return Err(std::io::Error::from(
                        streaming_host_virtual_screen::CaptureDenial::LeaseEnded,
                    )
                    .into());
                }
                Unanswered => Decision::default(),
                UnexplainedFallback => {
                    parse(br#"{"disposition":{"Changed":"UseFallback"}}"#).unwrap()
                }
                ContradictoryDisposition => explained(FailureAction::FailOperation),
            };
            // Only inspect scoped descriptors and metadata. No import or GPU operation.
            let (read, write) = std::io::pipe()?;
            Ok(Some(VirtualFrame {
                width: 1,
                height: 1,
                sequence: 37,
                timestamp_ns: 42,
                modifier: 0,
                fourcc: u32::from_le_bytes(*b"XR24"),
                color: FrameColor::Srgb,
                gamma_lut: None,
                planes: vec![FramePlane {
                    dma_buf: read.into(),
                    acquire_fence: Some(write.into()),
                    pitch: 4,
                    offset: 0,
                }],
            }))
        }
    }

    fn fixture(peer: Peer) -> Display {
        Display {
            process: None,
            source: VirtualScreenSource {
                card: Some(3),
                connector: 9,
            },
            runtime: Runtime::new(Gate::new(Some(peer), true, false).unwrap()),
        }
    }

    #[test]
    fn checked_capture_decisions_and_scoped_views() {
        let violation = Arc::new(AtomicBool::new(false));
        let observed = violation.clone();
        let delivered = Arc::new(AtomicBool::new(false));
        let frame_seen = delivered.clone();
        let mut e = fixture(Peer::new(move |m, bytes| match m {
            "display.authorize" => json(true),
            "display.diagnostic" => {
                let data: Value = parse(bytes)?;
                observed.store(
                    data["record"]["operation"] == "virtual_screen.capture",
                    SeqCst,
                );
                Err(Error::failed("dropped diagnostic"))
            }
            "display.frame" => {
                let metadata: Value = parse(bytes)?;
                let plane = &metadata["DmaBuf"]["planes"][0];
                assert_eq!(metadata["DmaBuf"]["sequence"], 37);
                assert_eq!(
                    view("plane0", "dmabuf.fd")?.0.get(),
                    plane["fd"].as_u64().unwrap() as usize + 1
                );
                assert_eq!(
                    view("fence0", "sync.fd")?.0.get(),
                    plane["acquire_fence"].as_u64().unwrap() as usize + 1
                );
                frame_seen.store(true, SeqCst);
                Ok(vec![])
            }
            _ => panic!("unexpected callback"),
        }));
        contract::verify(|scenario| {
            let cleaned = Arc::new(AtomicUsize::new(0));
            e.runtime.capture = Some(Box::new(Fixture(scenario, cleaned.clone())));
            let result = e.call("capture.next", &[]);
            assert!(view("plane0", "dmabuf.fd").is_err());
            let sent = delivered.swap(false, SeqCst);
            let effect = match result {
                Err(error) => {
                    if scenario == Scenario::Failed {
                        assert!(error.message.contains("LeaseEnded"));
                    }
                    assert!(!sent);
                    Effect::Failed
                }
                Ok(bytes) => {
                    let reply: Value = parse(&bytes).unwrap();
                    assert_eq!(reply["ready"], sent);
                    if !sent {
                        Effect::Idle
                    } else if reply["decision"]["explanation"]["audit_id"] == 18 {
                        Effect::Fallback
                    } else {
                        Effect::Delivered
                    }
                }
            };
            e.call("capture.close", &[]).unwrap();
            assert_eq!(cleaned.load(SeqCst), 1);
            (effect, violation.swap(false, SeqCst))
        });
    }

    #[test]
    fn revoked_delivery_discards_frame_and_retires_provider() {
        let mut e = fixture(Peer::new(|m, b| {
            assert_eq!(m, "display.authorize");
            json(parse::<Value>(b)?["method"] == "capture.next")
        }));
        let cleaned = Arc::new(AtomicUsize::new(0));
        e.runtime.capture = Some(Box::new(Fixture(Scenario::Fulfilled, cleaned.clone())));
        assert!(
            e.call("capture.next", &[])
                .unwrap_err()
                .message
                .contains("denied")
        );
        assert_eq!(cleaned.load(SeqCst), 1);
        assert!(e.runtime.capture.is_none());
        e.runtime.capture = Some(Box::new(Fixture(Scenario::Idle, cleaned.clone())));
        drop(e);
        assert_eq!(cleaned.load(SeqCst), 2);
    }
}
