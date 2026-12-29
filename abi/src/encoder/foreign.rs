//! The peer owns one encoder context per endpoint. Its callbacks use the
//! same payloads as the public methods, so bindings can delegate calls.
use super::*;
use host::lifecycle::{CleanupFailure, CleanupResult, ProviderContext};
use serde::de::DeserializeOwned;

pub(crate) struct Provider {
    pub(crate) peer: Peer,
    pub(crate) reuse: ResourceReuse,
    pub(crate) regions: bool,
}

fn invoke(peer: &Peer, method: &str, input: &[u8]) -> EncoderResult<Vec<u8>> {
    peer.invoke(method, input)
        .map_err(|_| EncoderError::new(EncoderErrorKind::Interrupted, "Encoder callback failed"))
}

fn request<T: DeserializeOwned>(peer: &Peer, method: &str, input: &[u8]) -> EncoderResult<T> {
    let bytes = invoke(peer, method, input)?;
    parse::<EncoderResult<T>>(&bytes)
        .map_err(|_| bad_reply())?
        .map_err(EncoderError::validated)
}

fn reported<T: DeserializeOwned>(
    method: &str,
    reply: EncoderResult<Vec<u8>>,
    decision: &mut Decision,
    logger: &Logger,
) -> EncoderResult<T> {
    let reply: Completion<EncoderResult<T>> = reply
        .and_then(|bytes| parse(&bytes).map_err(|_| bad_reply()))
        .inspect_err(|error| {
            *decision = Decision::explained(
                logger,
                error.warning(
                    method,
                    FailureAction::FailOperation,
                    "Encoder reply unavailable",
                    "The operation could not be confirmed.",
                ),
            );
        })?;
    *decision = reply.decision;
    if decision.validate().is_ok()
        && let Some(w) = decision.explanation()
    {
        let _ = logger.record_warning(w.clone());
    }
    reply.result.map_err(EncoderError::validated)
}

fn cleanup(peer: &Peer) -> CleanupResult {
    request::<()>(peer, "encoder.cleanup", b"null").map_err(|error| {
        let failure = CleanupFailure::new(error.reason());
        match error.audit_id() {
            Some(id) => failure.with_audit_id(id),
            None => failure,
        }
    })
}

impl Provider {
    fn start(
        &self,
        method: &str,
        candidate: &str,
        config: &EncoderConfig,
        context: &ProviderContext,
    ) -> EncoderResult<()> {
        let input = json(Route {
            candidate: candidate.into(),
            config: config.clone(),
        })
        .map_err(|_| bad_reply())?;
        // Also retire a partially initialized provider if transport or decoding failed.
        let peer = self.peer.clone();
        context.defer_cleanup(move || cleanup(&peer));
        request(&self.peer, method, &input)
    }
}

impl EncoderProvider for Provider {
    fn resource_reuse(&self, _: &str, _: &EncoderConfig) -> ResourceReuse {
        self.reuse.clone()
    }
    fn enumerate(&self) -> EncoderResult<Vec<EncoderCandidate>> {
        let list: Vec<EncoderCandidate> = request(&self.peer, "encoder.enumerate", b"null")?;
        let mut ids = std::collections::BTreeSet::new();
        if list
            .iter()
            .any(|c| !valid_backend_id(&c.id) || !ids.insert(c.id.as_str()))
        {
            return Err(bad_reply());
        }
        Ok(list)
    }
    fn probe(
        &self,
        candidate: &str,
        config: &EncoderConfig,
        context: &ProviderContext,
    ) -> EncoderResult<()> {
        self.start("encoder.probe", candidate, config, context)
    }
    fn open(
        &self,
        candidate: &str,
        config: &EncoderConfig,
        context: &ProviderContext,
    ) -> EncoderResult<Box<dyn EncoderSession>> {
        self.start("encoder.open", candidate, config, context)?;
        Ok(Box::new(Session {
            peer: self.peer.clone(),
            logger: context.logger().clone(),
            region_callback: self.regions,
            pending_regions: None,
        }))
    }
}

struct Session {
    peer: Peer,
    logger: Logger,
    region_callback: bool,
    pending_regions: Option<(u64, Vec<Region>)>,
}

impl EncoderSession for Session {
    fn set_regions(&mut self, sequence: u64, regions: &[Region]) {
        self.pending_regions = (self.region_callback && (1..=16).contains(&regions.len()))
            .then(|| (sequence, regions.to_vec()));
    }
    fn submit_reported(
        &mut self,
        frame: EncoderFrame,
        decision: &mut Decision,
    ) -> EncoderResult<SubmitResult> {
        let (width, height) = frame.dimensions();
        let regions = self
            .pending_regions
            .take()
            .filter(|(sequence, hints)| {
                *sequence == frame.sequence() && hints.iter().all(|r| r.fits(width, height))
            })
            .map(|(_, hints)| hints)
            .unwrap_or_default();
        let reply = media::invoke_submission(&self.peer, "encoder.submit", &frame, &regions)
            .map_err(|_| {
                EncoderError::new(
                    EncoderErrorKind::Interrupted,
                    "Encoder submission callback failed",
                )
            });
        let accepted: bool = reported("encoder.submit", reply, decision, &self.logger)?;
        Ok(if accepted {
            SubmitResult::Accepted
        } else {
            SubmitResult::Busy(frame)
        })
    }
    fn output_due(&mut self) -> EncoderResult<bool> {
        request(&self.peer, "encoder.output_due", b"null")
    }
    fn poll(&mut self) -> EncoderResult<Option<AccessUnit>> {
        match media::decode_output(&invoke(&self.peer, "encoder.poll", b"null")?)? {
            DrainResult::Output(unit) => Ok(Some(unit)),
            DrainResult::Pending => Ok(None),
            DrainResult::Complete => Err(bad_reply()),
        }
    }
    fn control(&mut self, control: EncoderControl) -> EncoderResult<ControlResult> {
        let logger = self.logger.clone();
        let mut decision = Decision::default();
        let result = self.control_reported(control, &logger, &mut decision);
        check_control_reply(result, &mut decision, &logger)
    }
    fn control_reported(
        &mut self,
        control: EncoderControl,
        logger: &Logger,
        decision: &mut Decision,
    ) -> EncoderResult<ControlResult> {
        reported(
            "encoder.control",
            invoke(
                &self.peer,
                "encoder.control",
                &json(control).map_err(|_| bad_reply())?,
            ),
            decision,
            logger,
        )
    }
    fn drain(&mut self) -> EncoderResult<DrainResult> {
        media::decode_output(&invoke(&self.peer, "encoder.drain", b"null")?)
    }
}
