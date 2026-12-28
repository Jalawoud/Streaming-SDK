use std::path::Path;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use streaming_portable::{bindings::*, ffi};

fn stream() -> Stream {
    Stream {
        session_id: u64::MAX - 1,
        generation: u64::MAX,
        resuming: true,
        app_id: u32::MAX,
        width: 3840,
        height: 2160,
        fps: 120,
        bitrate_bps: 5_000_000_000,
        codec: Codec::Hevc,
        bit_depth: BitDepth::Ten,
        chroma: Chroma::Yuv444,
        hdr_requested: true,
        audio: true,
        audio_duration_ms: 5,
        controller: true,
        haptics_pcm: true,
    }
}

fn phases() -> impl Iterator<Item = Phase> {
    (ffi::VS_PREPARING..=ffi::VS_APP_RETIRING).map(|code| Phase::try_from(code).unwrap())
}

#[test]
#[ignore = "requires an absolute path to a trusted example.session/1 plugin"]
fn shared_plugin() {
    let path = std::env::var_os("STREAMING_TEST_PORTABLE_PLUGIN").expect("missing trusted fixture");
    // SAFETY: the ignored test requires the operator's trusted fixture.
    let fixture = unsafe { TrustedLibrary::new(Path::new(&path)) };
    let open = || Host::load_trusted(fixture).unwrap();
    let query = Request::new("example.session", 1, "phase", &[]);
    let phase_of = |host: &mut Host| {
        let mut reply = [0xff; 2];
        assert_eq!(
            host.invoke(query, &mut reply[..1]),
            Ok(Completion::fulfilled(1))
        );
        assert_eq!(reply[1], 0xff);
        reply[0]
    };
    let mut first = open();
    let mut other = open();
    assert_eq!(phase_of(&mut first), 0);
    assert_eq!(
        first.prepare(&stream()),
        Ok(Completion::fulfilled(Plan {
            stick_deadzone: Some(4096),
            invert_right_y: Some(true),
            rumble_percent: Some(50),
            ..Plan::default()
        }))
    );
    for phase in phases() {
        assert_eq!(first.event(&stream(), phase), Ok(Completion::fulfilled(())));
        assert_eq!(phase_of(&mut first), phase as u8);
    }
    assert_eq!(phase_of(&mut other), 0);
    for request in [
        Request { major: 2, ..query },
        Request {
            operation: "write",
            ..query
        },
        Request {
            interface_id: "other",
            ..query
        },
    ] {
        assert_eq!(
            first.invoke(request, &mut [0]).unwrap_err().status,
            Status::Unsupported
        );
    }
    assert_eq!(
        first.invoke(query, &mut []).unwrap_err().status,
        Status::Limit
    );
    assert_eq!(
        first
            .invoke(
                Request {
                    data: &[0],
                    ..query
                },
                &mut [0]
            )
            .unwrap_err()
            .status,
        Status::Invalid
    );
    assert_eq!(phase_of(&mut first), Phase::AppRetiring as u8);
    assert_eq!(first.close(), Ok(Completion::fulfilled(())));
    assert_eq!(
        other.event(&stream(), Phase::Paused),
        Ok(Completion::fulfilled(()))
    );
    assert_eq!(phase_of(&mut other), Phase::Paused as u8);
    assert_eq!(phase_of(&mut open()), 0);
}

#[test]
fn load_rejects_unusable_paths_without_disclosing_them() {
    for path in ["./not-a-library", "library\0with-nul"] {
        // SAFETY: these invalid paths cannot reach the OS loader.
        let fixture = unsafe { TrustedLibrary::new(Path::new(path)) };
        let Err(error) = Host::load_trusted(fixture) else {
            panic!("opened invalid path")
        };
        assert_eq!(error.status, Status::Invalid);
        assert!(!format!("{error:?}").contains(path));
    }
}

#[test]
fn plans_and_events_survive_the_abi_and_thread_handoff() {
    #[derive(Default)]
    struct Recorder(Arc<Mutex<Vec<(Stream, Phase)>>>);

    fn plan() -> Plan {
        Plan {
            prefer_encoder: Some(format!("{}/{}", "a".repeat(128), "b".repeat(128))),
            rumble_percent: Some(0),
            haptics_percent: Some(100),
            stick_deadzone: Some(32767),
            invert_left_y: Some(false),
            invert_right_y: Some(true),
        }
    }

    impl Plugin for Recorder {
        fn prepare(&mut self, input: &Stream, services: Services<'_>) -> Reply<Plan> {
            assert_eq!(input, &stream());
            assert!(!services.available());
            Ok(Completion::fulfilled(plan()))
        }

        fn event(&mut self, input: &Stream, phase: Phase, _: Services<'_>) -> Reply<()> {
            self.0.lock().unwrap().push((*input, phase));
            Ok(Completion::fulfilled(()))
        }
    }

    let plugin = Recorder::default();
    let events = plugin.0.clone();
    let mut host = Host::attach(plugin).unwrap();
    assert_eq!(host.prepare(&stream()), Ok(Completion::fulfilled(plan())));
    std::thread::spawn(move || {
        for phase in phases() {
            assert_eq!(host.event(&stream(), phase), Ok(Completion::fulfilled(())));
        }
        assert_eq!(host.close(), Ok(Completion::fulfilled(())));
    })
    .join()
    .unwrap();
    assert_eq!(
        *events.lock().unwrap(),
        phases().map(|phase| (stream(), phase)).collect::<Vec<_>>()
    );
}

#[test]
fn operation_outcomes_are_local_and_recover_after_invalid_replies() {
    struct Changes;
    impl Plugin for Changes {
        fn prepare(&mut self, stream: &Stream, _: Services<'_>) -> Reply<Plan> {
            let plan = Plan {
                stick_deadzone: Some(42),
                ..Plan::default()
            };
            match stream.app_id {
                0 => Ok(Completion::fulfilled(Plan::default())),
                1 => Ok(Completion {
                    value: plan,
                    outcome: Outcome::Fallback(
                        Diagnostic::new("Profile absent", "Using default profile").with_audit_id(0),
                    ),
                }),
                2 => Err(
                    Error::new(Status::Denied, "Profile unavailable", "No profile applied")
                        .with_audit_id(u64::MAX),
                ),
                3 => panic!("untrusted panic text"),
                4 => Ok(Completion {
                    value: plan,
                    outcome: Outcome::Degraded(
                        Diagnostic::new("", "Missing a cause").with_audit_id(1),
                    ),
                }),
                5 => Ok(Completion::fulfilled(Plan {
                    rumble_percent: Some(101),
                    ..plan
                })),
                6 => Ok(Completion::fulfilled(Plan {
                    prefer_encoder: Some("a/b/c".into()),
                    ..plan
                })),
                7 => Err(Error::new(Status::Failed, "line\nbreak", "No reply")),
                8 => Err(Error::new(Status::Failed, "A".repeat(256), "No reply")),
                9 => Ok(Completion::fulfilled(Plan {
                    prefer_encoder: Some("abc\0def".into()),
                    ..plan
                })),
                _ => Ok(Completion::fulfilled(plan)),
            }
        }
    }
    let mut host = Host::attach(Changes).unwrap();
    let mut prepare = |app_id| host.prepare(&Stream { app_id, ..stream() });
    assert_eq!(prepare(0), Ok(Completion::fulfilled(Plan::default())));
    let fallback = prepare(1).unwrap();
    assert_eq!(fallback.value.stick_deadzone, Some(42));
    assert_eq!(
        fallback.outcome,
        Outcome::Fallback(
            Diagnostic::new("Profile absent", "Using default profile").with_audit_id(0)
        )
    );
    assert_eq!(
        prepare(2),
        Err(
            Error::new(Status::Denied, "Profile unavailable", "No profile applied")
                .with_audit_id(u64::MAX)
        )
    );
    let panic = prepare(3).unwrap_err();
    assert_eq!(panic.status, Status::Failed);
    assert!(!panic.diagnostic.reason.contains("untrusted"));
    for app_id in 4..=9 {
        let violation = prepare(app_id).unwrap_err();
        assert_eq!(violation.status, Status::Contract);
        assert!(!violation.diagnostic.reason.contains('\n'));
        if app_id == 4 {
            assert_eq!(violation.diagnostic.audit_id, Some(1));
        }
    }
    assert_eq!(prepare(10).unwrap().value.stick_deadzone, Some(42));
}

#[test]
fn host_services_are_scoped_and_preserve_denials_and_changed_outcomes() {
    struct Consumer;
    const REQUEST: Request<'static> = Request {
        interface_id: "example.profile",
        major: 2,
        operation: "read",
        data: &[0, 255],
    };
    impl Plugin for Consumer {
        fn prepare(&mut self, _stream: &Stream, services: Services<'_>) -> Reply<Plan> {
            let mut data = [0; 2];
            let count = services.invoke(REQUEST, &mut data)?;
            assert_eq!(count.value, 2);
            Ok(count.map(|_| Plan {
                stick_deadzone: Some(u16::from_be_bytes(data)),
                ..Plan::default()
            }))
        }

        fn event(&mut self, _: &Stream, _: Phase, services: Services<'_>) -> Reply<()> {
            assert!(services.available());
            services
                .invoke(REQUEST, &mut [0; 2])
                .map(|reply| reply.map(|_| ()))
        }
    }
    let mut host = Host::attach(Consumer).unwrap();
    let reason =
        Diagnostic::new("Défaut détecté", "Selected the available profile").with_audit_id(73);
    let service = |request: Request<'_>, output: &mut [u8]| {
        assert_eq!(request, REQUEST);
        output.copy_from_slice(&[0x10, 0x00]);
        Ok(Completion {
            value: 2,
            outcome: Outcome::Degraded(reason.clone()),
        })
    };
    let denied = Error::new(
        Status::Denied,
        "No profile grant",
        "The profile was not read",
    )
    .with_audit_id(91);
    let deny = |_: Request<'_>, _: &mut [u8]| Err(denied.clone());
    let fail = |_: Request<'_>, _: &mut [u8]| -> Reply<usize> { panic!("host callback failed") };
    assert_eq!(host.prepare_with(&stream(), &deny), Err(denied));
    assert_eq!(
        host.prepare_with(&stream(), &fail).unwrap_err().status,
        Status::Failed
    );
    assert_eq!(
        host.prepare_with(&stream(), &service),
        Ok(Completion {
            value: Plan {
                stick_deadzone: Some(4096),
                ..Plan::default()
            },
            outcome: Outcome::Degraded(reason.clone()),
        })
    );
    assert_eq!(
        host.event_with(&stream(), Phase::Activated, &service)
            .unwrap()
            .outcome,
        Outcome::Degraded(reason)
    );
    assert_eq!(
        host.prepare(&stream()).unwrap_err().status,
        Status::Unsupported
    );
}

#[test]
fn invocations_check_ids_bounds_and_explicit_empty_results() {
    struct Echo(Arc<AtomicUsize>);
    impl Plugin for Echo {
        fn invoke(&mut self, request: Request<'_>, output: &mut [u8]) -> Reply<usize> {
            self.0.fetch_add(1, Ordering::Relaxed);
            if output.len() >= request.data.len() {
                output[..request.data.len()].copy_from_slice(request.data);
            }
            Ok(Completion::fulfilled(request.data.len()))
        }
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let mut host = Host::attach(Echo(calls.clone())).unwrap();
    let request = Request::new("example.echo", 1, "read", &[]);
    let sensitive = Request {
        data: &[237, 235, 239],
        ..request
    };
    assert!(!format!("{sensitive:?}").contains("237"));
    for invalid in [
        Request {
            major: 0,
            ..request
        },
        Request {
            operation: "",
            ..request
        },
        Request {
            interface_id: "x\0y",
            ..request
        },
        Request {
            operation: "x/y",
            ..request
        },
        Request {
            interface_id: &"x".repeat(129),
            ..request
        },
    ] {
        assert_eq!(
            host.invoke(invalid, &mut []).unwrap_err().status,
            Status::Invalid
        );
    }
    let bytes = vec![7; ffi::VS_MAX_BYTES + 1];
    let mut output = vec![0; bytes.len()];
    assert_eq!(
        host.invoke(
            Request {
                data: &bytes,
                ..request
            },
            &mut []
        )
        .unwrap_err()
        .status,
        Status::Limit
    );
    assert_eq!(
        host.invoke(request, &mut output).unwrap_err().status,
        Status::Limit
    );
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    let request_max = Request {
        data: &bytes[..ffi::VS_MAX_BYTES],
        ..request
    };
    assert_eq!(
        host.invoke(request_max, &mut []).unwrap_err().status,
        Status::Contract
    );
    assert_eq!(host.invoke(request, &mut []), Ok(Completion::fulfilled(0)));
    assert_eq!(
        host.invoke(request_max, &mut output[..ffi::VS_MAX_BYTES]),
        Ok(Completion::fulfilled(ffi::VS_MAX_BYTES))
    );
    assert_eq!(request_max.data, &output[..ffi::VS_MAX_BYTES]);
    assert_eq!(calls.load(Ordering::Relaxed), 3);
}

#[test]
fn cleanup_runs_once_and_never_alters_prior_results() {
    struct Cleanup {
        calls: Arc<AtomicUsize>,
        panic: bool,
    }
    impl Plugin for Cleanup {
        fn close(&mut self) -> Reply<()> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            if self.panic {
                panic!("cleanup failed");
            }
            Err(
                Error::new(Status::Failed, "The release failed", "No further callbacks")
                    .with_audit_id(4),
            )
        }
    }
    impl Drop for Cleanup {
        fn drop(&mut self) {
            self.calls.fetch_add(1, Ordering::Relaxed);
            if self.panic {
                panic!("drop failed");
            }
        }
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let open = |panic| {
        Host::attach(Cleanup {
            calls: calls.clone(),
            panic,
        })
        .unwrap()
    };
    let mut host = open(false);
    let result = host.prepare(&stream());
    let warning = host.close().unwrap_err();
    assert_eq!(warning.diagnostic.audit_id, Some(4));
    assert_eq!(result, Ok(Completion::fulfilled(Plan::default())));
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    drop(open(true));
    assert_eq!(calls.load(Ordering::Relaxed), 4);
    assert_eq!(open(true).close().unwrap_err().status, Status::Failed);
    assert_eq!(calls.load(Ordering::Relaxed), 6);
}

#[test]
fn factory_checks_layout_before_constructing_and_contains_panics() {
    struct Empty;
    impl Plugin for Empty {}
    let mut slot = ffi::vs_plugin::default();
    let size = size_of::<ffi::vs_plugin>();
    let factory = || -> Result<Empty, Error> { panic!("failed startup") };
    // SAFETY: slot is live and writable, no test factory can transfer a context.
    unsafe {
        assert_eq!(export(2, size, &mut slot, factory), ffi::VS_INCOMPATIBLE);
        assert_eq!(
            export(1, size - 1, &mut slot, factory),
            ffi::VS_INCOMPATIBLE
        );
        assert_eq!(export(1, size, &mut slot, factory), ffi::VS_FAILED);
        assert_eq!(
            export(1, size, &mut slot, || -> Result<Empty, Error> {
                Err(Error::new(
                    Status::Unavailable,
                    "Setup failed",
                    "No callback instance",
                ))
            }),
            ffi::VS_UNAVAILABLE
        );
    }
    assert!(slot.context.is_null());
}

#[test]
fn session_only_v1_host_receives_the_prefix_and_no_tail_write() {
    // This host predates the optional media slot. The immediately adjacent
    // canary detects an overrun even when the total allocation is large enough.
    #[repr(C)]
    #[derive(Default)]
    struct SessionTable {
        abi_version: u32,
        struct_size: u32,
        context: *mut std::ffi::c_void,
        prepare: ffi::vs_prepare_fn,
        event: ffi::vs_event_fn,
        invoke: ffi::vs_invoke_fn,
        destroy: ffi::vs_destroy_fn,
    }
    #[repr(C)]
    struct Storage {
        table: SessionTable,
        canary: [u8; 16],
    }

    struct Session(Arc<AtomicUsize>);
    struct Observer;
    impl Plugin for Observer {
        const OBSERVE_MEDIA: bool = true;
    }
    impl Plugin for Session {
        fn close(&mut self) -> Reply<()> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(Completion::fulfilled(()))
        }
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let size = size_of::<SessionTable>();
    let mut storage = Storage {
        table: SessionTable::default(),
        canary: [0xa5; 16],
    };
    assert_eq!(size, std::mem::offset_of!(ffi::vs_plugin, observe));
    let slot = std::ptr::from_mut(&mut storage).cast::<ffi::vs_plugin>();
    let mut host = std::ptr::null_mut();
    let mut outcome = ffi::vs_outcome::default();
    // SAFETY: slot has the complete, aligned v1 session prefix. The host
    // takes ownership of exactly one plugin context after vs_attach.
    unsafe {
        assert_eq!(
            export(1, size, slot, || -> Result<Observer, Error> {
                panic!("premature observer setup")
            }),
            ffi::VS_INCOMPATIBLE
        );
        for short in [size - 1, size + 1, size_of::<ffi::vs_plugin>() - 1] {
            assert_eq!(
                export(1, short, slot, || Ok(Session(calls.clone()))),
                ffi::VS_INCOMPATIBLE
            );
            assert_eq!(Arc::strong_count(&calls), 1);
        }
        assert_eq!(
            export(1, size, slot, || Ok(Session(calls.clone()))),
            ffi::VS_OK
        );
        assert_eq!(ffi::vs_attach(slot, &mut host), ffi::VS_OK);
        assert_eq!(
            ffi::vs_capabilities(host),
            ffi::VS_CAP_PREPARE | ffi::VS_CAP_EVENT | ffi::VS_CAP_INVOKE
        );
        assert_eq!(ffi::vs_close(host, &mut outcome), ffi::VS_OK);
    }
    assert_eq!(storage.table.struct_size as usize, size);
    assert_eq!(storage.canary, [0xa5; 16]);
    assert_eq!(outcome.action, ffi::VS_FULFILLED);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}
