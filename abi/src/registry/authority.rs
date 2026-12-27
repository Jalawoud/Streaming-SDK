//! A registry keeps one authority for its whole lifetime. Imported targets
//! carry their original gate, recorder, enforcement callback and deadline.
use super::*;
use crate::admission::{RequestGrant, SessionGrant};
use services::{Enforcement, ManagedTarget, MemoryAuditRecorder, NetworkHost, StderrEmergencyLog};
use std::{
    sync::OnceLock,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Mode {
    Private,
    Shared,
}

pub(super) enum Authority {
    Private {
        host: NetworkHost,
        audit: Arc<MemoryAuditRecorder>,
        enforcement: Arc<OnceLock<Enforcement>>,
        deadline: Option<Instant>,
        active: bool,
    },
    Request {
        request: Arc<RequestGrant>,
        session: Option<Arc<SessionGrant>>,
    },
    Session(Arc<SessionGrant>),
}

impl Authority {
    pub(super) fn open(mode: Option<Mode>, deadline_ms: Option<u32>) -> Result<Self> {
        let count = crate::shared::shared_count();
        if count == 0 {
            if matches!(mode, Some(Mode::Shared)) {
                return Err(Error::invalid("A managed admission request is required"));
            }
            let audit = Arc::new(MemoryAuditRecorder::new(256usize.try_into().unwrap()));
            return Ok(Self::Private {
                host: NetworkHost::new(audit.clone(), Arc::new(StderrEmergencyLog)),
                audit,
                deadline: deadline_ms.map(|ms| Instant::now() + Duration::from_millis(ms.into())),
                enforcement: Arc::default(),
                active: false,
            });
        }
        if matches!(mode, Some(Mode::Private)) || deadline_ms.is_some() {
            return Err(Error::invalid(
                "Imported targets retain their host and deadline",
            ));
        }
        let request = shared::<RequestGrant>()
            .ok_or_else(|| Error::invalid("A managed admission request is required"))?;
        let session = shared::<SessionGrant>();
        if count != 1 + usize::from(session.is_some()) {
            return Err(Error::invalid("Unexpected encoder admission grant"));
        }
        if session.as_ref().is_some_and(|s| !request.matches(s)) {
            return Err(Error::invalid(
                "Request and session require the same admission host",
            ));
        }
        Ok(Self::Request { request, session })
    }

    pub(super) fn audit(&self) -> Arc<MemoryAuditRecorder> {
        match self {
            Self::Private { audit, .. } => audit.clone(),
            Self::Request { request, .. } => request.audit(),
            Self::Session(session) => session.audit(),
        }
    }

    pub(super) fn enforcement(&self) -> Option<(Enforcement, Option<bool>)> {
        match self {
            Self::Private { enforcement, .. } => Some((*enforcement.get()?, None)),
            Self::Request { request, .. } => Some((request.enforcement()?, request.delivery())),
            Self::Session(session) => Some((session.enforcement()?, session.delivery())),
        }
    }

    pub(super) fn check(&self) -> Result<()> {
        let closed = match self {
            Self::Private { enforcement, .. } => enforcement.get().is_some(),
            Self::Request { request, .. } => {
                request.ensure_idle()?;
                request.closed()
            }
            Self::Session(session) => {
                session.ensure_idle()?;
                session.closed()
            }
        };
        if closed {
            return Err(Error::failed("Host closed the target. Read enforcement."));
        }
        Ok(())
    }

    /// Retain the same target across unresolved retries of this registry.
    pub(super) fn request(&self) -> Result<ManagedTarget> {
        match self {
            Self::Private {
                host, enforcement, ..
            } => {
                let enforced = enforcement.clone();
                Ok(host.manage_request(move |e| {
                    let _ = enforced.set(e);
                }))
            }
            Self::Request { request, .. } => request.take(),
            Self::Session(_) => Err(Error::invalid("Already active")),
        }
    }

    pub(super) fn activate(&mut self, video: &EncoderVideo) -> Result<u64> {
        match self {
            Self::Private {
                host,
                enforcement,
                active,
                ..
            } => {
                if *active {
                    return Err(Error::invalid("Already active"));
                }
                if enforcement.get().is_some() {
                    return Err(Error::failed("Host closed the target. Read enforcement."));
                }
                let enforced = enforcement.clone();
                let target = host.manage_session(move |e| {
                    let _ = enforced.set(e);
                });
                let id = target.id().serial();
                video.activate(target).map_err(layer)?;
                *active = true;
                Ok(id)
            }
            Self::Request { request, session } => {
                let session = session
                    .as_ref()
                    .ok_or_else(|| Error::invalid("A managed active session is required"))?;
                // An exchange retires preparation authority before its writer
                // can confirm success. Only that confirmation allows promotion.
                request.ensure_idle()?;
                request.can_activate()?;
                let target = session.take()?;
                let id = target.id().serial();
                video.activate(target).map_err(layer)?;
                *self = Self::Session(session.clone());
                self.check()?;
                Ok(id)
            }
            Self::Session(_) => Err(Error::invalid("Already active")),
        }
    }

    pub(super) fn assessment(
        &self,
        input: &[u8],
    ) -> Result<(reporting_sdk::Condition, services::HostEvidence)> {
        match self {
            Self::Private { deadline, .. } => crate::admission::assessment(input, *deadline),
            Self::Request { request, .. } => request.assessment(input),
            Self::Session(session) => session.assessment(input),
        }
    }
}
