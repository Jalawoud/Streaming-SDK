//! The trusted embedding host binds identity to the peer registration.
//! Its grant is scoped to the method and normalized resource selection.
use super::*;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use host::{
    encoder::EncoderFrame,
    stream::{CaptureProvider, ProviderError},
};
use host::{
    logging::{Diagnostic, FailureAction, Logger},
    outcome::{Decision, Disposition, report_violation},
};
use serde::Serialize;
use std::{io, sync::Arc};

pub(super) struct Gate {
    peer: Option<Arc<Peer>>,
    pub display_log: Logger,
    #[cfg(target_os = "linux")]
    pub capture_log: Logger,
    pub watch_cancel: bool,
}
impl Gate {
    pub(super) fn new(peer: Option<Peer>, diagnostics: bool, watch_cancel: bool) -> Result<Self> {
        if (diagnostics || watch_cancel) && peer.is_none() {
            return Err(Error::invalid("display callbacks require a host peer"));
        }
        // A placement reporter can outlive the endpoint while its helper exits.
        // Only an in-flight callback may keep the foreign registration alive.
        let peer = peer.map(Arc::new);
        let logger = |module: &'static str| {
            let Some(owner) = peer.as_ref().filter(|_| diagnostics).map(Arc::downgrade) else {
                return Logger::stderr(module);
            };
            let late = Logger::stderr(module).forwarded();
            Logger::with_diagnostics(move |record| {
                let Some(peer) = owner.upgrade().map(|owner| (*owner).clone()) else {
                    return match record {
                        Diagnostic::Warning(w) => late.record_warning(w.clone()),
                        Diagnostic::Failure(f) => late.record(f.clone()),
                        Diagnostic::Log(r) => late.record_log(r.clone()),
                    };
                };
                let data = serde_json::to_vec(&object!({"module":module,"record":record}))?;
                peer.invoke("display.diagnostic", &data)
                    .map_err(|_| io::Error::other("display diagnostic unavailable"))?;
                Ok(())
            })
            .with_owner(module)
        };
        Ok(Self {
            display_log: logger(engine::MODULE_ID),
            #[cfg(target_os = "linux")]
            capture_log: logger(settings::MODULE_ID),
            peer,
            watch_cancel,
        })
    }

    pub fn authorize(
        &self,
        method: &str,
        source: impl Serialize,
        request: impl Serialize,
    ) -> Result<&Peer> {
        let peer = self
            .peer
            .as_deref()
            .ok_or_else(|| Error::invalid("trusted display host required"))?;
        let data = json(object!({"method":method,"source":source,"request":request}))?;
        if !peer
            .invoke("display.authorize", &data)
            .is_ok_and(|bytes| bytes == b"true")
        {
            return Err(Error::failed("display operation denied by host"));
        }
        Ok(peer)
    }

    // A grant can expire while the provider waits. Check again immediately
    // before lending a frame. No frame or descriptor escapes this callback.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub fn poll<C: CaptureProvider + ?Sized>(
        &self,
        source: serde_json::Value,
        provider: &mut C,
        into_frame: impl FnOnce(C::Frame) -> EncoderFrame,
        failure: impl FnOnce(ProviderError) -> Error,
    ) -> Result<Vec<u8>> {
        self.authorize("capture.next", &source, ())?;
        let mut decision = Decision::default();
        let result = provider.capture(&mut decision);
        #[cfg(target_os = "linux")]
        let (logger, operation) = (&self.capture_log, "virtual_screen.capture");
        #[cfg(target_os = "macos")]
        let (logger, operation) = (&self.display_log, "capture.frame");
        confirmed(logger, operation, &decision, result.is_ok(), false)?;
        let frame = result.map_err(failure)?;
        let ready = frame.is_some();
        if let Some(frame) = frame {
            let peer = self.authorize("capture.deliver", source, ())?;
            crate::encoder::media::invoke_frame(peer, "display.frame", &into_frame(frame))?;
        }
        json(object!({"ready": ready, "decision": decision}))
    }

    pub fn cancelled(&self) -> bool {
        self.watch_cancel
            && !self.peer.as_ref().is_some_and(|peer| {
                peer.invoke("display.cancelled", &[])
                    .is_ok_and(|v| v == b"false")
            })
    }

    pub fn check_cancel(&self) -> Result<()> {
        if self.cancelled() {
            return Err(Error::failed("display preparation cancelled"));
        }
        Ok(())
    }
}

pub(super) fn confirmed(
    logger: &Logger,
    op: &str,
    decision: &Decision,
    success: bool,
    fallback: bool,
) -> Result<()> {
    decision
        .check_result(success)
        .and_then(|()| {
            if fallback {
                decision.check(Some(Disposition::Changed(FailureAction::UseFallback)))
            } else {
                Ok(())
            }
        })
        .map_err(|cause| {
            report_violation(
                logger,
                op,
                cause,
                "The host cannot use this unconfirmed display result.",
            );
            Error::failed(format!("{op}: {cause}"))
        })
}
