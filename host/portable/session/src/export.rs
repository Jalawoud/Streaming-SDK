//! Publish existing Rust SDK [SessionHooks] as a portable [Plugin].
//!
//! The host can move a handle between calls. A private owner thread keeps
//! the provider, its non-Send scope and its release callbacks together.
//! Only owned session values cross this boundary.

use crate::bindings::{
    self, Completion, Diagnostic, Error, Outcome, Plugin, Reply, Services, Status,
};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
    time::{Duration, Instant},
};
use streaming_host_sdk::{
    encoder::{BitDepth, Chroma, Codec},
    lifecycle::{CleanupFailure, ProviderContext, ProviderScope, ProviderStop},
    logging::{FailureAction, Logger, Warning, worker_logger},
    network::NetworkError,
    outcome::{Decision, report_violation},
    session::{ApplicationPhase, Phase, SessionEvent, SessionHooks, StreamInfo},
    stream::ProviderResult,
};

const OWNER_BUDGET: Duration = Duration::from_millis(250);
const PREPARE_BUDGET: Duration = Duration::from_millis(100);
type Task = Box<dyn FnOnce(&mut dyn SessionHooks, &ProviderContext) + Send>;

/// One session provider. Each factory call must create a fresh instance.
/// Use [crate::export_plugin!] to publish the resulting plugin in a cdylib.
pub struct Hooks {
    jobs: Option<SyncSender<Task>>,
    stop: ProviderStop,
    finished: Receiver<Option<Diagnostic>>,
    logger: Logger,
}

impl Hooks {
    /// Initialize the SDK provider on its owner thread. Reserve resources and
    /// register rollback with the supplied scope before returning a provider.
    /// Factory errors must contain a log-safe reason and effect.
    pub fn start<P: SessionHooks>(
        logger: Logger,
        create: impl FnOnce(&ProviderContext) -> Result<P, Error> + Send + 'static,
    ) -> Result<Self, Error> {
        let logger = worker_logger(&logger);
        let owner_log = logger.clone();
        let (jobs, queue) = mpsc::sync_channel::<Task>(1);
        let (register, registered) = mpsc::sync_channel(0);
        let (ready, startup) = mpsc::channel();
        let (done, finished) = mpsc::channel();
        let deadline = Instant::now() + OWNER_BUDGET;
        thread::Builder::new()
            .name("vibe-session-hooks".into())
            .spawn(move || {
                let mut scope = ProviderScope::new(owner_log);
                if register.send(scope.stop_handle()).is_err() {
                    return;
                }
                let context = scope.context();
                let initialized = catch_unwind(AssertUnwindSafe(|| create(&context)))
                    .unwrap_or_else(|_| Err(unavailable("The session factory panicked")));
                let mut provider = match initialized {
                    Ok(provider) => provider,
                    Err(error) => {
                        // Report the original failure before attempting rollback.
                        let _ = ready.send(Err(error));
                        drop(scope);
                        let _ = done.send(None);
                        return;
                    }
                };
                scope.started();
                if ready.send(Ok(())).is_ok() {
                    for task in queue {
                        if context.cancellation().is_cancelled()
                            || catch_unwind(AssertUnwindSafe(|| task(&mut provider, &context)))
                                .is_err()
                        {
                            break;
                        }
                    }
                }
                let mut diagnostic = None;
                scope.finish_with(|| {
                    let result = catch_unwind(AssertUnwindSafe(|| provider.cleanup()))
                        .unwrap_or_else(|_| {
                            Err(CleanupFailure::new("The provider cleanup hook panicked"))
                        });
                    if let Err(failure) = &result {
                        diagnostic = Some(Diagnostic {
                            reason: failure.reason().into(),
                            effect: "The host continues teardown and may start another provider"
                                .into(),
                            audit_id: failure.audit_id(),
                        });
                    }
                    result
                });
                scope.drop_owner(provider);
                drop(scope);
                let _ = done.send(diagnostic);
            })
            .map_err(|_| {
                report(
                    &logger,
                    unavailable("Could not start the session owner thread"),
                )
            })?;
        let remaining = || deadline.saturating_duration_since(Instant::now());
        let stop = registered.recv_timeout(remaining()).map_err(|_| {
            report(
                &logger,
                unavailable("The session owner did not start in time"),
            )
        })?;
        let mut instance = Self {
            jobs: Some(jobs),
            stop,
            finished,
            logger,
        };
        let error = match startup.recv_timeout(remaining()) {
            Ok(Ok(())) if Instant::now() < deadline => return Ok(instance),
            Ok(Err(error)) => error,
            _ => unavailable("Session initialization was interrupted or late"),
        };
        let error = report(&instance.logger, error);
        let _ = instance.retire(remaining());
        Err(error)
    }

    fn call<T: Send + 'static>(
        &self,
        budget: Duration,
        run: impl FnOnce(&mut dyn SessionHooks, &ProviderContext) -> Reply<T> + Send + 'static,
    ) -> Reply<T> {
        let (send, receive) = mpsc::channel();
        let deadline = Instant::now() + budget;
        let task = Box::new(
            move |provider: &mut dyn SessionHooks, context: &ProviderContext| {
                if Instant::now() >= deadline {
                    return;
                }
                let result = run(provider, context);
                // A descheduled host may wake after both the deadline and a
                // late reply. A result produced out of budget must never win.
                if Instant::now() < deadline {
                    let _ = send.send(result);
                }
            },
        );
        let jobs = self
            .jobs
            .as_ref()
            .ok_or_else(|| report(&self.logger, unavailable("The session owner has retired")))?;
        jobs.try_send(task).map_err(|error| {
            let error = match error {
                mpsc::TrySendError::Full(_) => Error::new(
                    Status::Busy,
                    "The session owner is busy",
                    "This callback was skipped",
                ),
                mpsc::TrySendError::Disconnected(_) => unavailable("The session owner stopped"),
            };
            report(&self.logger, error)
        })?;
        receive
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| {
                report(
                    &self.logger,
                    unavailable("The session callback was interrupted or late"),
                )
            })?
    }

    fn retire(&mut self, budget: Duration) -> Completion<()> {
        let Some(jobs) = self.jobs.take() else {
            return Completion::fulfilled(());
        };
        self.stop.cancel();
        drop(jobs);
        let diagnostic = match self.finished.recv_timeout(budget) {
            Ok(None) => return Completion::fulfilled(()),
            Ok(Some(diagnostic)) => diagnostic,
            Err(_) => {
                let reason = "The session owner could not confirm release before the deadline";
                let effect = "The host continues teardown without waiting for this instance";
                CleanupFailure::new(reason).warn(
                    &self.logger,
                    "Session cleanup is unconfirmed",
                    effect,
                );
                Diagnostic::new(reason, effect)
            }
        };
        Completion {
            value: (),
            outcome: Outcome::Degraded(diagnostic),
        }
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        let _ = self.retire(OWNER_BUDGET);
    }
}

fn unavailable(reason: &'static str) -> Error {
    Error::new(
        Status::Unavailable,
        reason,
        "The host receives no session contribution from this operation",
    )
}

fn report(logger: &Logger, error: Error) -> Error {
    let mut warning = Warning::new(
        "Session export failed",
        super::bounded(&error.diagnostic.reason),
        super::bounded(&error.diagnostic.effect),
    )
    .for_operation("session.export", FailureAction::FailOperation);
    warning.audit_id = error.diagnostic.audit_id;
    let _ = logger.record_warning(warning);
    error
}

fn completion<T>(
    operation: &'static str,
    context: &ProviderContext,
    decision: &Decision,
    result: ProviderResult<T>,
) -> Reply<T> {
    let violation = decision.check_result(result.is_ok()).err();
    let effect = "The host cannot rely on this callback's reply";
    if let Some(cause) = violation {
        report_violation(context.logger(), operation, cause, effect);
    }
    // A failed network operation has its own host-issued receipt. Preserve
    // that receipt even when the provider forgot to settle its callback.
    if let Err(error) = &result
        && let Some(network) = error.downcast_ref::<NetworkError>()
    {
        let (status, reason, audit_id) = match network {
            NetworkError::Denied { reason, audit_id } => (Status::Denied, *reason, *audit_id),
            NetworkError::Io { audit_id, .. } => (Status::Failed, "Network I/O failed", *audit_id),
        };
        let explanation = decision.explanation().filter(|_| violation.is_none());
        let effect = explanation.map_or(effect, |warning| super::bounded(&warning.outcome));
        let receipt = Error::new(status, reason, effect).with_audit_id(audit_id);
        if explanation.and_then(|w| w.audit_id) != Some(audit_id) {
            return Err(report(context.logger(), receipt));
        }
        return Err(receipt);
    }
    if let Some(cause) = violation {
        let mut error = Error::new(Status::Contract, cause, effect);
        error.diagnostic.audit_id = decision.explanation().and_then(|w| w.audit_id);
        return Err(error);
    }
    let outcome = if let Some(warning) = decision.explanation() {
        let diagnostic = Diagnostic {
            reason: super::bounded(&warning.reason).into(),
            effect: super::bounded(&warning.outcome).into(),
            audit_id: warning.audit_id,
        };
        match warning.action {
            FailureAction::UseFallback => Outcome::Fallback(diagnostic),
            FailureAction::Degrade => Outcome::Degraded(diagnostic),
            FailureAction::FailOperation => {
                let mut failure = Error {
                    status: Status::Failed,
                    diagnostic,
                };
                if let Err(error) = &result
                    && let Some(cause) = error.downcast_ref::<Error>()
                {
                    failure.status = cause.status;
                    failure.diagnostic.audit_id =
                        cause.diagnostic.audit_id.or(failure.diagnostic.audit_id);
                }
                return Err(failure);
            }
        }
    } else {
        Outcome::Fulfilled
    };
    // check_result already required a failure decision for every error.
    result
        .map(|value| Completion { value, outcome })
        .map_err(|_| unavailable("The session operation returned no result"))
}

impl Plugin for Hooks {
    fn prepare(&mut self, stream: &bindings::Stream, _: Services<'_>) -> Reply<bindings::Plan> {
        let info = stream_info(stream);
        self.call(PREPARE_BUDGET, move |provider, context| {
            let mut decision = Decision::default();
            let result = provider.prepare(&info, context, &mut decision);
            Ok(
                completion("session.prepare", context, &decision, result)?.map(|plan| {
                    bindings::Plan {
                        prefer_encoder: plan.prefer_encoder,
                        rumble_percent: plan.rumble_percent,
                        haptics_percent: plan.haptics_percent,
                        stick_deadzone: plan.stick_deadzone,
                        invert_left_y: plan.invert_left_y,
                        invert_right_y: plan.invert_right_y,
                    }
                }),
            )
        })
    }

    fn event(
        &mut self,
        stream: &bindings::Stream,
        phase: bindings::Phase,
        _: Services<'_>,
    ) -> Reply<()> {
        let event = SessionEvent {
            stream: stream_info(stream),
            phase: session_phase(phase),
        };
        self.call(OWNER_BUDGET, move |provider, context| {
            let mut decision = Decision::default();
            let result = provider.event(&event, context, &mut decision);
            completion("session.event", context, &decision, result)
        })
    }

    fn close(&mut self) -> Reply<()> {
        Ok(self.retire(OWNER_BUDGET))
    }
}

/// Reconstruct the negotiated properties from a portable descriptor.
pub fn stream_info(stream: &bindings::Stream) -> StreamInfo {
    StreamInfo {
        session_id: stream.session_id,
        generation: stream.generation,
        resuming: stream.resuming,
        app_id: stream.app_id,
        width: stream.width,
        height: stream.height,
        fps: stream.fps,
        bitrate_bps: stream.bitrate_bps,
        codec: match stream.codec {
            bindings::Codec::H264 => Codec::H264,
            bindings::Codec::Hevc => Codec::Hevc,
            bindings::Codec::Av1 => Codec::Av1,
            bindings::Codec::PyroWave => Codec::PyroWave,
        },
        bit_depth: match stream.bit_depth {
            bindings::BitDepth::Eight => BitDepth::Eight,
            bindings::BitDepth::Ten => BitDepth::Ten,
        },
        chroma: match stream.chroma {
            bindings::Chroma::Yuv420 => Chroma::Yuv420,
            bindings::Chroma::Yuv444 => Chroma::Yuv444,
        },
        hdr_requested: stream.hdr_requested,
        audio: stream.audio,
        audio_duration_ms: stream.audio_duration_ms,
        controller: stream.controller,
        haptics_pcm: stream.haptics_pcm,
    }
}

/// Translate a portable notification into the SDK phase.
pub fn session_phase(phase: bindings::Phase) -> Phase {
    use bindings::Phase as Wire;
    match phase {
        Wire::Preparing => Phase::Preparing,
        Wire::Activated => Phase::Activated,
        Wire::Connected => Phase::Connected,
        Wire::Paused => Phase::Paused,
        Wire::Aborted => Phase::Aborted,
        Wire::Ended => Phase::Ended,
        Wire::AppStarting => Phase::Application(ApplicationPhase::Starting),
        Wire::AppRunning => Phase::Application(ApplicationPhase::Running),
        Wire::AppLaunchFailed => Phase::Application(ApplicationPhase::LaunchFailed),
        Wire::AppStatusUnavailable => Phase::Application(ApplicationPhase::StatusUnavailable),
        Wire::AppExited => Phase::Application(ApplicationPhase::Exited),
        Wire::AppUnsuccessfulExit => Phase::Application(ApplicationPhase::UnsuccessfulExit),
        Wire::AppRetiring => Phase::Application(ApplicationPhase::Retiring),
    }
}
