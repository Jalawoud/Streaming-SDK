use std::{io, path::PathBuf, sync::mpsc};
use streaming_host_sdk::{
    encoder,
    lifecycle::ProviderScope,
    logging::{self, Logger},
    outcome::{
        Decision,
        contract::{self, Effect, Scenario},
    },
    session::{Phase as SdkPhase, SessionEvent, SessionHooks, StreamInfo, StreamPlan},
};
use streaming_portable_session::{Listener, bindings::*};

fn info(app_id: u32) -> StreamInfo {
    StreamInfo {
        session_id: 1,
        generation: u64::MAX,
        resuming: true,
        app_id,
        width: 1920,
        height: 1080,
        fps: 60,
        bitrate_bps: 45_000_000,
        codec: encoder::Codec::Av1,
        bit_depth: encoder::BitDepth::Ten,
        chroma: encoder::Chroma::Yuv444,
        hdr_requested: false,
        audio: false,
        audio_duration_ms: 0,
        controller: true,
        haptics_pcm: false,
    }
}

#[test]
#[ignore = "requires rejected, media-only and dependency fixtures from tools/verify-linux.sh"]
fn rejection_is_independent_of_rollback_and_its_sink() {
    for (variable, status, receipt) in [
        (
            "STREAMING_TEST_PORTABLE_REJECTED",
            Status::Incompatible,
            Some(8702),
        ),
        (
            "STREAMING_TEST_PORTABLE_MEDIA_ONLY",
            Status::Unsupported,
            Some(8702),
        ),
        (
            "STREAMING_TEST_PORTABLE_DEPENDENCY",
            Status::Incompatible,
            None,
        ),
    ] {
        let path = PathBuf::from(std::env::var_os(variable).unwrap());
        // SAFETY: the verification script supplies the three SDK fixtures.
        #[allow(unsafe_code)]
        let fixture = unsafe { TrustedLibrary::new(&path) };
        for broken_sink in [false, true] {
            let mut warnings = vec![];
            let result = Listener::load_trusted_with(fixture, |warning| {
                warnings.push(warning);
                assert!(!broken_sink, "simulated diagnostic outage");
            });
            let Err(error) = result else {
                panic!("accepted {variable}")
            };
            assert_eq!(error.status, status);
            assert_eq!(error.diagnostic.audit_id, None);
            assert_eq!(warnings.len(), usize::from(receipt.is_some()));
            assert_eq!(warnings.first().and_then(|w| w.audit_id), receipt);
        }
    }
}

#[test]
#[ignore = "requires tests/outcomes.c compiled as a trusted shared library"]
fn native_session_outcomes_recover_with_a_broken_log_sink() {
    let path = PathBuf::from(std::env::var_os("STREAMING_TEST_PORTABLE_OUTCOMES").unwrap());
    // SAFETY: the test harness supplies the trusted SDK outcome fixture.
    #[allow(unsafe_code)]
    let fixture = unsafe { TrustedLibrary::new(&path) };
    let mut listener = Listener::load_trusted(fixture).unwrap();
    let (tx, rx) = mpsc::channel();
    let mut scope = ProviderScope::new(Logger::with_diagnostics(move |d| {
        if let logging::Diagnostic::Warning(warning) = d {
            tx.send(warning.clone()).unwrap();
        }
        Err(io::ErrorKind::BrokenPipe.into())
    }));
    scope.started();
    let ctx = scope.context();
    let mut decision = Decision::default();
    contract::verify(|case| {
        let id = match case {
            Scenario::Fulfilled => 1,
            Scenario::Idle => 2,
            Scenario::ExplainedFallback => 3,
            Scenario::Failed => 4,
            Scenario::Unanswered => 5,
            Scenario::UnexplainedFallback => 6,
            Scenario::ContradictoryDisposition => 7,
            Scenario::Recovery => 8,
        };
        let result = listener.prepare(&info(id), &ctx, &mut decision);
        decision.check_result(result.is_ok()).unwrap();
        let logged = rx.try_recv().ok();
        assert_eq!(logged.as_ref(), decision.explanation());
        assert_eq!(
            logged.as_ref().and_then(|w| w.audit_id),
            match id {
                3 | 4 | 6 => Some(u64::from(id) + 70),
                _ => None,
            }
        );
        let violation = logged.as_ref().is_some_and(|w| {
            assert_eq!(w.operation, "session.prepare");
            w.warning.contains("contract")
        });
        let effect = match result {
            Ok(plan) if plan == StreamPlan::default() => Effect::Idle,
            Ok(plan) => {
                assert_eq!(plan.stick_deadzone, Some(0));
                assert_eq!(plan.invert_left_y, Some(false));
                assert_eq!(plan.prefer_encoder.as_deref(), Some("fixture/test"));
                if logged.is_some() {
                    Effect::Fallback
                } else {
                    Effect::Delivered
                }
            }
            Err(error) => {
                let status = error.downcast_ref::<Error>().unwrap().status;
                assert_eq!(
                    status,
                    if id == 4 {
                        Status::Denied
                    } else {
                        Status::Contract
                    }
                );
                Effect::Failed
            }
        };
        (effect, violation)
    });

    // No event callback was installed. Neither the last plan's explanation
    // nor a missing optional method should become a spurious failure.
    listener
        .event(
            &SessionEvent {
                stream: info(1),
                phase: SdkPhase::Activated,
            },
            &ctx,
            &mut decision,
        )
        .unwrap();
    assert_eq!(decision, Decision::fulfilled());
    assert!(rx.try_recv().is_err());
    scope.finish_with(|| listener.cleanup());
    assert!(listener.host_mut().is_none());
}

#[test]
fn cleanup_receipt_is_warning_only_and_destruction_is_single_use() {
    struct Profile(mpsc::Sender<()>);
    impl Plugin for Profile {
        fn close(&mut self) -> Reply<()> {
            self.0.send(()).unwrap();
            Err(
                Error::new(Status::Failed, "A counter was lost", "Recording ended")
                    .with_audit_id(71),
            )
        }
    }
    let (closed, closes) = mpsc::channel();
    let mut listener = Listener::new(Host::attach(Profile(closed)).unwrap());
    let (tx, rx) = mpsc::channel();
    let mut scope = ProviderScope::new(Logger::new(move |event| {
        tx.send(event.clone()).unwrap();
        Ok(())
    }));
    scope.started();
    let mut decision = Decision::default();
    let result = listener
        .prepare(&info(9), &scope.context(), &mut decision)
        .unwrap();
    scope.finish_with(|| listener.cleanup());
    listener.cleanup().unwrap();
    assert_eq!(closes.try_iter().count(), 1);
    let diagnostic = rx.try_recv().unwrap();
    assert_eq!(diagnostic.audit_id, Some(71));
    assert_eq!(diagnostic.action, logging::FailureAction::Degrade);
    assert_eq!(decision, Decision::fulfilled());
    assert_eq!(result, StreamPlan::default());
}
