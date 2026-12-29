//! Adapt one portable instance to the existing supervised session listener.
//! No peer credentials, OS handles, or broker grants cross this boundary.
//! Run the listener on its owner thread and use the host's usual deadlines.
use bindings::{Diagnostic, Error, Host, Outcome, Reply, Status, TrustedLibrary};
use std::panic::{AssertUnwindSafe, catch_unwind};
pub use streaming_portable::bindings;
pub mod export;
#[cfg(feature = "media-worker")]
pub mod isolated;
pub mod media;
use streaming_host_sdk::{
    encoder::{BitDepth, Chroma, Codec},
    lifecycle::{CleanupFailure, CleanupResult, ProviderContext},
    logging::{FailureAction, Warning},
    outcome::Decision,
    session::{ApplicationPhase, Phase, SessionEvent, SessionHooks, StreamInfo, StreamPlan},
    stream::ProviderResult,
};
pub use streaming_portable::export_plugin;

/// One host-selected listener. The host remains responsible for merging and
/// applying valid suggestions and for deciding whether to continue a stream.
pub struct Listener(Option<Host>);

impl Listener {
    pub fn new(host: Host) -> Self {
        Self(Some(host))
    }

    /// Load only an operator-approved image and its trusted dependencies.
    /// The native loader may execute constructors before the ABI check.
    pub fn load_trusted(library: TrustedLibrary<'_>) -> Result<Self, Error> {
        Self::load_trusted_with(library, |_| {})
    }

    /// Report a failed rollback even when registration failed before the
    /// provider scope took ownership of the instance.
    pub fn load_trusted_with(
        library: TrustedLibrary<'_>,
        on_rollback: impl FnOnce(Diagnostic),
    ) -> Result<Self, Error> {
        let mut sink = Some(on_rollback);
        let mut warn = |diagnostic| {
            if let Some(report) = sink.take() {
                let _ = catch_unwind(AssertUnwindSafe(|| report(diagnostic)));
            }
        };
        let host = Host::load_trusted_with(library, &mut warn)?;
        if !host.capabilities().prepare() && !host.capabilities().event() {
            if let Some(diagnostic) = cleanup_diagnostic(host) {
                warn(diagnostic);
            }
            return Err(Error::new(
                Status::Unsupported,
                "The library exposes no session callbacks",
                "The session listener was not installed",
            ));
        }
        Ok(Self::new(host))
    }

    /// The application can call the provider's explicitly granted methods
    /// on the same owner thread. No instance survives retirement.
    pub fn host_mut(&mut self) -> Option<&mut Host> {
        self.0.as_mut()
    }

    fn active(&mut self) -> Result<&mut Host, Error> {
        self.host_mut().ok_or_else(|| {
            Error::new(
                Status::Unavailable,
                "The session listener has retired",
                "The host skips this callback",
            )
        })
    }
}

/// Convert a negotiated session into its portable descriptor.
pub fn stream(info: &StreamInfo) -> bindings::Stream {
    bindings::Stream {
        session_id: info.session_id,
        generation: info.generation,
        resuming: info.resuming,
        app_id: info.app_id,
        width: info.width,
        height: info.height,
        fps: info.fps,
        bitrate_bps: info.bitrate_bps,
        codec: match info.codec {
            Codec::H264 => bindings::Codec::H264,
            Codec::Hevc => bindings::Codec::Hevc,
            Codec::Av1 => bindings::Codec::Av1,
            Codec::PyroWave => bindings::Codec::PyroWave,
        },
        bit_depth: match info.bit_depth {
            BitDepth::Eight => bindings::BitDepth::Eight,
            BitDepth::Ten => bindings::BitDepth::Ten,
        },
        chroma: match info.chroma {
            Chroma::Yuv420 => bindings::Chroma::Yuv420,
            Chroma::Yuv444 => bindings::Chroma::Yuv444,
        },
        hdr_requested: info.hdr_requested,
        audio: info.audio,
        audio_duration_ms: info.audio_duration_ms,
        controller: info.controller,
        haptics_pcm: info.haptics_pcm,
    }
}

fn phase(phase: Phase) -> Result<bindings::Phase, Error> {
    use bindings::Phase as Wire;
    Ok(match phase {
        Phase::Preparing => Wire::Preparing,
        Phase::Activated => Wire::Activated,
        Phase::Connected => Wire::Connected,
        Phase::Paused => Wire::Paused,
        Phase::Aborted => Wire::Aborted,
        Phase::Ended => Wire::Ended,
        Phase::Application(ApplicationPhase::Starting) => Wire::AppStarting,
        Phase::Application(ApplicationPhase::Running) => Wire::AppRunning,
        Phase::Application(ApplicationPhase::LaunchFailed) => Wire::AppLaunchFailed,
        Phase::Application(ApplicationPhase::StatusUnavailable) => Wire::AppStatusUnavailable,
        Phase::Application(ApplicationPhase::Exited) => Wire::AppExited,
        Phase::Application(ApplicationPhase::UnsuccessfulExit) => Wire::AppUnsuccessfulExit,
        Phase::Application(ApplicationPhase::Retiring) => Wire::AppRetiring,
        _ => {
            return Err(Error::new(
                Status::Unsupported,
                "This phase requires a newer native interface",
                "The host skips this notification",
            ));
        }
    })
}

// Leave room for the SDK's combined 512-byte legacy diagnostic and its
// delimiters. Keep audit receipts independent of display text truncation.
fn bounded(text: &str) -> &str {
    let text = text.trim();
    &text[..text.floor_char_boundary(200)]
}

fn settle<T>(
    operation: &'static str,
    context: &ProviderContext,
    decision: &mut Decision,
    reply: Reply<T>,
) -> ProviderResult<T> {
    let explain = |action, diagnostic: &Diagnostic, violation| {
        let summary = if violation {
            "Portable plugin outcome violated its contract"
        } else {
            "Portable session callback reported a change"
        };
        let mut warning = Warning::new(
            summary,
            bounded(&diagnostic.reason),
            bounded(&diagnostic.effect),
        )
        .for_operation(operation, action);
        warning.audit_id = diagnostic.audit_id;
        Decision::explained(context.logger(), warning)
    };
    match reply {
        Ok(completion) => {
            *decision = match completion.outcome {
                Outcome::Fulfilled => Decision::fulfilled(),
                Outcome::Fallback(d) => explain(FailureAction::UseFallback, &d, false),
                Outcome::Degraded(d) => explain(FailureAction::Degrade, &d, false),
            };
            Ok(completion.value)
        }
        Err(error) => {
            *decision = explain(
                FailureAction::FailOperation,
                &error.diagnostic,
                error.status == Status::Contract,
            );
            Err(error.into())
        }
    }
}

impl Listener {
    /// Prepare while lending a host-selected service for this callback only.
    pub fn prepare_with(
        &mut self,
        info: &StreamInfo,
        service: Option<&dyn bindings::Service>,
        context: &ProviderContext,
        decision: &mut Decision,
    ) -> ProviderResult<StreamPlan> {
        if self
            .0
            .as_ref()
            .is_some_and(|host| !host.capabilities().prepare())
        {
            return decision.fulfill(Ok(StreamPlan::default()));
        }
        let result = self.active().and_then(|host| match service {
            Some(service) => host.prepare_with(&stream(info), service),
            None => host.prepare(&stream(info)),
        });
        let plan = settle("session.prepare", context, decision, result)?;
        Ok(StreamPlan {
            prefer_encoder: plan.prefer_encoder,
            rumble_percent: plan.rumble_percent,
            haptics_percent: plan.haptics_percent,
            stick_deadzone: plan.stick_deadzone,
            invert_left_y: plan.invert_left_y,
            invert_right_y: plan.invert_right_y,
        })
    }

    /// Notify while lending a host-selected service for this callback only.
    pub fn event_with(
        &mut self,
        event: &SessionEvent,
        service: Option<&dyn bindings::Service>,
        context: &ProviderContext,
        decision: &mut Decision,
    ) -> ProviderResult<()> {
        if self
            .0
            .as_ref()
            .is_some_and(|host| !host.capabilities().event())
        {
            return decision.fulfill(Ok(()));
        }
        let result = self.active().and_then(|host| {
            let descriptor = stream(&event.stream);
            let phase = phase(event.phase)?;
            match service {
                Some(service) => host.event_with(&descriptor, phase, service),
                None => host.event(&descriptor, phase),
            }
        });
        settle("session.event", context, decision, result)
    }
}

impl SessionHooks for Listener {
    fn prepare(
        &mut self,
        info: &StreamInfo,
        context: &ProviderContext,
        decision: &mut Decision,
    ) -> ProviderResult<StreamPlan> {
        self.prepare_with(info, None, context, decision)
    }

    fn event(
        &mut self,
        event: &SessionEvent,
        context: &ProviderContext,
        decision: &mut Decision,
    ) -> ProviderResult<()> {
        self.event_with(event, None, context, decision)
    }

    fn cleanup(&mut self) -> CleanupResult {
        let Some(host) = self.0.take() else {
            return Ok(());
        };
        close(host)
    }
}

fn cleanup_diagnostic(host: Host) -> Option<Diagnostic> {
    Some(match host.close() {
        Ok(reply) => match reply.outcome {
            Outcome::Fulfilled => return None,
            Outcome::Fallback(d) | Outcome::Degraded(d) => d,
        },
        Err(error) => error.diagnostic,
    })
}

fn close(host: Host) -> CleanupResult {
    // ProviderScope delivers cleanup diagnostics as warnings and continues
    // independent release steps even if a plugin couldn't finish.
    let Some(d) = cleanup_diagnostic(host) else {
        return Ok(());
    };
    let mut failure = CleanupFailure::new(bounded(&d.reason));
    if let Some(id) = d.audit_id {
        failure = failure.with_audit_id(id);
    }
    Err(failure)
}
