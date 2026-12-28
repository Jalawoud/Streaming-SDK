use std::{
    sync::{Mutex, mpsc},
    thread,
    time::Duration,
};
use streaming_host_sdk::{
    encoder::{BitDepth, Chroma, Codec},
    lifecycle::{CleanupResult, ProviderContext, ProviderScope, contract as lifecycle},
    logging::{Diagnostic, FailureAction, Logger, Warning},
    outcome::{
        Decision,
        contract::{self, Effect, Scenario},
    },
    session::{ApplicationPhase, Phase, SessionEvent, SessionHooks, StreamInfo, StreamPlan},
    stream::ProviderResult,
};
use streaming_portable_session::{
    Listener,
    bindings::{Error, Host, Outcome, Plan, Status, Stream},
    export::Hooks,
};

const LIMIT: Duration = Duration::from_secs(2);

struct Fixture(lifecycle::Fixture);

impl SessionHooks for Fixture {
    fn prepare(
        &mut self,
        _: &StreamInfo,
        context: &ProviderContext,
        decision: &mut Decision,
    ) -> ProviderResult<StreamPlan> {
        if let Err(error) = self.0.operate() {
            *decision = Decision::explained(
                context.logger(),
                Warning::new(
                    "Controller profile unavailable",
                    &error.to_string(),
                    "No settings are contributed",
                )
                .for_operation("session.prepare", FailureAction::FailOperation),
            );
            return Err(error.into());
        }
        decision.fulfill(Ok(StreamPlan {
            stick_deadzone: Some(4096),
            ..Default::default()
        }))
    }

    fn cleanup(&mut self) -> CleanupResult {
        self.0.cleanup()
    }
}

#[test]
fn native_export_runs_lifecycle_matrix_on_the_owner_thread() {
    lifecycle::verify(LIMIT, |fixture| {
        let hooks = Hooks::start(fixture.logger(), move |context| {
            fixture
                .prepare_with_cleanup_hook(context)
                .and_then(|()| fixture.start())
                .map_err(|error| {
                    Error::new(
                        Status::Failed,
                        error.to_string(),
                        "This fixture could not start",
                    )
                })?;
            Ok(Fixture(fixture))
        })
        .map_err(|error| error.diagnostic.reason)?;
        let mut host = Host::attach(hooks).unwrap();
        let result = host.prepare(&Stream::default());
        let closed = host.close().unwrap();
        if let Outcome::Degraded(diagnostic) = closed.outcome
            && diagnostic.reason == "fixture release failed"
        {
            assert_eq!(diagnostic.audit_id, Some(741));
        }
        let plan = result.map_err(|error| error.diagnostic.reason)?;
        assert_eq!(plan.value.stick_deadzone, Some(4096));
        Ok(())
    });
}

struct Matrix(mpsc::Receiver<Scenario>);

impl SessionHooks for Matrix {
    fn prepare(
        &mut self,
        _: &StreamInfo,
        context: &ProviderContext,
        decision: &mut Decision,
    ) -> ProviderResult<StreamPlan> {
        let logger = context.logger();
        let plan = StreamPlan {
            invert_left_y: Some(false),
            ..Default::default()
        };
        let warning = |reason, action| {
            Warning::new(
                "Using the neutral profile",
                reason,
                "The controller keeps its default profile",
            )
            .for_operation("session.prepare", action)
            .with_audit_id(555)
        };
        match self.0.recv_timeout(LIMIT)? {
            Scenario::Fulfilled | Scenario::Recovery => decision.fulfill(Ok(plan)),
            Scenario::Idle => decision.fulfill(Ok(StreamPlan::default())),
            Scenario::ExplainedFallback => {
                *decision = Decision::explained(
                    logger,
                    warning("Profile unavailable", FailureAction::UseFallback),
                );
                Ok(plan)
            }
            Scenario::Failed => {
                *decision = Decision::explained(
                    logger,
                    warning("Profile failed", FailureAction::FailOperation),
                );
                Err("A private provider error must not cross the boundary".into())
            }
            Scenario::Unanswered => {
                let _ = logger.log_warning("Unrelated warning", "Other operation", "Other effect");
                Ok(plan)
            }
            Scenario::UnexplainedFallback => {
                *decision = Decision::with_explanation(warning("", FailureAction::UseFallback));
                Ok(plan)
            }
            Scenario::ContradictoryDisposition => {
                *decision = Decision::with_explanation(warning(
                    "Claimed failure",
                    FailureAction::FailOperation,
                ));
                Ok(plan)
            }
        }
    }
}

#[test]
fn outcomes_survive_diagnostic_loss_and_recover_on_the_same_instance() {
    let (send, receive) = mpsc::channel();
    let (reports, diagnostics) = mpsc::channel();
    let logger = Logger::with_diagnostics(move |record| {
        if let Diagnostic::Warning(warning) = record {
            let _ = reports.send(warning.clone());
        }
        Err(std::io::ErrorKind::BrokenPipe.into())
    });
    let hooks = Hooks::start(logger, |_| Ok(Matrix(receive))).unwrap();
    let mut host = Host::attach(hooks).unwrap();
    contract::verify(|scenario| {
        send.send(scenario).unwrap();
        match host.prepare(&Stream::default()) {
            Ok(reply) if reply.value == Plan::default() => (Effect::Idle, false),
            Ok(reply) => {
                assert_eq!(reply.value.invert_left_y, Some(false));
                match reply.outcome {
                    Outcome::Fulfilled => (Effect::Delivered, false),
                    Outcome::Fallback(d) => {
                        assert_eq!(d.audit_id, Some(555));
                        assert_eq!(d.reason, "Profile unavailable");
                        (Effect::Fallback, false)
                    }
                    Outcome::Degraded(_) => panic!("unexpected degraded outcome"),
                }
            }
            Err(error) if error.status == Status::Failed => {
                assert_eq!(error.diagnostic.reason, "Profile failed");
                assert_eq!(error.diagnostic.audit_id, Some(555));
                (Effect::Failed, false)
            }
            Err(error) => {
                assert_eq!(error.status, Status::Contract);
                let violation = loop {
                    let w = diagnostics.recv_timeout(LIMIT).unwrap();
                    if w.warning == "Plugin operation outcome violated its contract" {
                        break w;
                    }
                };
                assert_eq!(violation.reason, error.diagnostic.reason);
                (Effect::Failed, violation.operation == "session.prepare")
            }
        }
    });
    assert_eq!(host.close().unwrap().outcome, Outcome::Fulfilled);
}

struct Owner {
    thread: thread::ThreadId,
    events: mpsc::Sender<SessionEvent>,
}

impl SessionHooks for Owner {
    fn prepare(
        &mut self,
        info: &StreamInfo,
        _: &ProviderContext,
        decision: &mut Decision,
    ) -> ProviderResult<StreamPlan> {
        assert_eq!(self.thread, thread::current().id());
        assert_eq!(info.session_id, u64::MAX);
        decision.fulfill(Ok(StreamPlan {
            prefer_encoder: Some("vendor/codec".into()),
            stick_deadzone: Some(32767),
            invert_left_y: Some(true),
            invert_right_y: Some(false),
            haptics_percent: Some(100),
            rumble_percent: Some(0),
        }))
    }
    fn event(
        &mut self,
        event: &SessionEvent,
        _: &ProviderContext,
        decision: &mut Decision,
    ) -> ProviderResult<()> {
        assert_eq!(self.thread, thread::current().id());
        self.events.send(*event)?;
        decision.fulfill(Ok(()))
    }
    fn cleanup(&mut self) -> CleanupResult {
        assert_eq!(self.thread, thread::current().id());
        Ok(())
    }
}

#[test]
fn round_trip_preserves_values_and_owner_across_host_threads() {
    let logger = Logger::new(|_| Ok(()));
    let (tx, rx) = mpsc::channel();
    let (done, released) = mpsc::channel();
    let hooks = Hooks::start(logger.clone(), move |context| {
        let owner = thread::current().id();
        let cancel = context.cancellation();
        context.defer_cleanup(move || {
            assert!(cancel.is_cancelled());
            assert_eq!(owner, thread::current().id());
            done.send(()).unwrap();
            Ok(())
        });
        Ok(Owner {
            thread: owner,
            events: tx,
        })
    })
    .unwrap();
    let mut listener = Listener::new(Host::attach(hooks).unwrap());
    let scope = ProviderScope::new(logger);
    let stream = StreamInfo {
        session_id: u64::MAX,
        generation: 7,
        resuming: true,
        app_id: 42,
        width: 3840,
        height: 2160,
        fps: 120,
        bitrate_bps: 5_000_000_000,
        codec: Codec::Av1,
        bit_depth: BitDepth::Ten,
        chroma: Chroma::Yuv444,
        hdr_requested: true,
        audio: true,
        audio_duration_ms: 5,
        controller: true,
        haptics_pcm: true,
    };
    let mut decision = Decision::default();
    let plan = listener
        .prepare(&stream, &scope.context(), &mut decision)
        .unwrap();
    assert_eq!(decision, Decision::fulfilled());
    assert_eq!(
        plan,
        StreamPlan {
            prefer_encoder: Some("vendor/codec".into()),
            stick_deadzone: Some(32767),
            invert_left_y: Some(true),
            invert_right_y: Some(false),
            haptics_percent: Some(100),
            rumble_percent: Some(0),
        }
    );
    thread::spawn(move || {
        let scope = ProviderScope::new(Logger::new(|_| Ok(())));
        for phase in [
            Phase::Preparing,
            Phase::Activated,
            Phase::Connected,
            Phase::Paused,
            Phase::Aborted,
            Phase::Ended,
            Phase::Application(ApplicationPhase::Starting),
            Phase::Application(ApplicationPhase::Running),
            Phase::Application(ApplicationPhase::LaunchFailed),
            Phase::Application(ApplicationPhase::StatusUnavailable),
            Phase::Application(ApplicationPhase::Exited),
            Phase::Application(ApplicationPhase::UnsuccessfulExit),
            Phase::Application(ApplicationPhase::Retiring),
        ] {
            let event = SessionEvent { phase, stream };
            let mut decision = Decision::default();
            listener
                .event(&event, &scope.context(), &mut decision)
                .unwrap();
            assert_eq!(decision, Decision::fulfilled());
            assert_eq!(rx.recv_timeout(LIMIT).unwrap(), event);
        }
        listener.cleanup().unwrap();
        listener.cleanup().unwrap();
    })
    .join()
    .unwrap();
    released.recv_timeout(LIMIT).unwrap();
    assert!(released.try_recv().is_err());
}

#[test]
fn blocked_logger_cannot_block_a_changed_outcome_or_retirement() {
    let (release, wait) = mpsc::channel();
    let wait = Mutex::new(wait);
    let logger = Logger::new(move |_| {
        let _ = wait.lock().unwrap().recv_timeout(LIMIT);
        Ok(())
    });
    let (send, receive) = mpsc::channel();
    let hooks = Hooks::start(logger, |_| Ok(Matrix(receive))).unwrap();
    let mut host = Host::attach(hooks).unwrap();
    send.send(Scenario::ExplainedFallback).unwrap();
    let reply = host.prepare(&Stream::default()).unwrap();
    assert!(matches!(reply.outcome, Outcome::Fallback(_)));
    assert_eq!(host.close().unwrap().outcome, Outcome::Fulfilled);
    release.send(()).unwrap();
}

#[test]
fn network_receipts_survive_a_missing_decision_without_exposing_io_text() {
    use streaming_host_sdk::network::NetworkError;
    struct Receipts;
    impl SessionHooks for Receipts {
        fn prepare(
            &mut self,
            stream: &StreamInfo,
            context: &ProviderContext,
            decision: &mut Decision,
        ) -> ProviderResult<StreamPlan> {
            if stream.generation == 1 {
                return Err(NetworkError::Denied {
                    reason: "RESOURCE_NOT_GRANTED",
                    audit_id: 714,
                }
                .into());
            }
            *decision = Decision::explained(
                context.logger(),
                Warning::new(
                    "Profile request failed",
                    "Transport unavailable",
                    "No profile selected",
                )
                .for_operation("session.prepare", FailureAction::FailOperation)
                .with_audit_id(715),
            );
            Err(NetworkError::Io {
                source: std::io::Error::other("sensitive remote endpoint"),
                audit_id: 715,
            }
            .into())
        }
    }
    let logger = Logger::new(|_| Err(std::io::ErrorKind::BrokenPipe.into()));
    let mut host = Host::attach(Hooks::start(logger, |_| Ok(Receipts)).unwrap()).unwrap();
    let denied = host
        .prepare(&Stream {
            generation: 1,
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(denied.status, Status::Denied);
    assert_eq!(denied.diagnostic.reason, "RESOURCE_NOT_GRANTED");
    assert_eq!(denied.diagnostic.audit_id, Some(714));
    let io = host.prepare(&Stream::default()).unwrap_err();
    assert_eq!(io.status, Status::Failed);
    assert_eq!(io.diagnostic.reason, "Network I/O failed");
    assert_eq!(io.diagnostic.effect, "No profile selected");
    assert_eq!(io.diagnostic.audit_id, Some(715));
}

#[test]
fn panicking_callbacks_stop_the_instance_and_release_registered_steps() {
    struct Panicking;
    impl SessionHooks for Panicking {
        fn prepare(
            &mut self,
            _: &StreamInfo,
            _: &ProviderContext,
            _: &mut Decision,
        ) -> ProviderResult<StreamPlan> {
            panic!("private payload")
        }
    }
    let logger = Logger::new(|_| Ok(()));
    let (done, finished) = mpsc::channel();
    let hooks = Hooks::start(logger, move |context| {
        context.defer_cleanup(move || {
            done.send(()).unwrap();
            Ok(())
        });
        Ok(Panicking)
    })
    .unwrap();
    let mut host = Host::attach(hooks).unwrap();
    let error = host.prepare(&Stream::default()).unwrap_err();
    assert_eq!(error.status, Status::Unavailable);
    assert!(!error.diagnostic.reason.contains("private"));
    finished.recv_timeout(LIMIT).unwrap();
    assert_eq!(
        host.prepare(&Stream::default()).unwrap_err().status,
        Status::Unavailable
    );
    assert_eq!(host.close().unwrap().outcome, Outcome::Fulfilled);
}

#[test]
fn startup_and_operation_timeouts_signal_cancellation_and_drop_only_their_owner() {
    struct Blocked(mpsc::Sender<()>);
    fn wait(context: &ProviderContext) {
        let end = std::time::Instant::now() + LIMIT;
        while !context.cancellation().is_cancelled() {
            assert!(
                std::time::Instant::now() < end,
                "cancellation was never signaled"
            );
            thread::sleep(Duration::from_millis(1));
        }
    }
    impl SessionHooks for Blocked {
        fn prepare(
            &mut self,
            _: &StreamInfo,
            ctx: &ProviderContext,
            decision: &mut Decision,
        ) -> ProviderResult<StreamPlan> {
            wait(ctx);
            decision.fulfill(Ok(StreamPlan::default()))
        }
        fn cleanup(&mut self) -> CleanupResult {
            self.0.send(()).unwrap();
            Ok(())
        }
    }
    for stall_on_start in [false, true] {
        let (release, closed) = mpsc::channel();
        let hooks = Hooks::start(Logger::new(|_| Ok(())), move |ctx| {
            if stall_on_start {
                wait(ctx);
            }
            Ok(Blocked(release))
        });
        if stall_on_start {
            assert!(matches!(
                hooks,
                Err(Error {
                    status: Status::Unavailable,
                    ..
                })
            ));
        } else {
            let mut host = Host::attach(hooks.unwrap()).unwrap();
            assert_eq!(
                host.prepare(&Stream::default()).unwrap_err().status,
                Status::Unavailable
            );
            drop(host);
        }
        closed.recv_timeout(LIMIT).unwrap();
        assert!(closed.try_recv().is_err());
    }
}

#[test]
fn late_results_do_not_become_the_next_generations_plan() {
    struct Late(mpsc::Receiver<()>);
    impl SessionHooks for Late {
        fn prepare(
            &mut self,
            info: &StreamInfo,
            _: &ProviderContext,
            decision: &mut Decision,
        ) -> ProviderResult<StreamPlan> {
            if info.generation == 1 {
                self.0.recv_timeout(LIMIT)?;
            }
            decision.fulfill(Ok(StreamPlan {
                stick_deadzone: Some(info.generation as u16),
                ..Default::default()
            }))
        }
    }
    let (release, held) = mpsc::channel();
    let hooks = Hooks::start(Logger::new(|_| Ok(())), |_| Ok(Late(held))).unwrap();
    let mut host = Host::attach(hooks).unwrap();
    let mut stream = Stream {
        generation: 1,
        ..Default::default()
    };
    assert_eq!(
        host.prepare(&stream).unwrap_err().status,
        Status::Unavailable
    );
    release.send(()).unwrap();
    stream.generation = 2;
    assert_eq!(host.prepare(&stream).unwrap().value.stick_deadzone, Some(2));
}
