//! A grant transfers the managed target once. Repeated exports share the
//! same slot. Wire identities cannot select or reconstruct authority.
use super::*;
use std::sync::{
    Weak,
    atomic::{AtomicBool, Ordering},
};

#[derive(Clone)]
pub(super) struct Host {
    pub host: NetworkHost,
    pub origin: Origin,
    pub journal: Arc<Journal>,
    pub deadline: Option<Instant>,
    pub peer: Option<Peer>,
    pub logger: Logger,
    pub stages: Vec<&'static str>,
}

/// Evidence must survive journal eviction. Every session has independent state.
pub(super) struct State {
    pub id: TargetId,
    pending: Mutex<Option<(ReasonCode, services::AuditId)>>,
    pub closed: AtomicBool,
}
#[derive(Default)]
pub(super) struct States(Mutex<Vec<Weak<State>>>);
impl States {
    pub fn register(&self, id: TargetId) -> Arc<State> {
        let state = Arc::new(State {
            id,
            pending: Mutex::new(None),
            closed: false.into(),
        });
        let mut states = self.0.lock().unwrap_or_else(|e| e.into_inner());
        states.retain(|s| s.strong_count() != 0);
        states.push(Arc::downgrade(&state));
        state
    }
    pub fn record(&self, event: &AuditEvent) {
        if !matches!(&event.evidence, Evidence::Host(_)) {
            return;
        }
        let Some(state) = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter_map(Weak::upgrade)
            .find(|s| s.id == event.target)
        else {
            return;
        };
        let reason = event.condition.reason;
        let mut pending = state.pending.lock().unwrap_or_else(|e| e.into_inner());
        match event.decision {
            Decision::NeedsEvidence => *pending = Some((reason, event.id)),
            Decision::UseFallback { .. } if pending.is_some_and(|(old, _)| old == reason) => {
                *pending = None
            }
            Decision::Reject | Decision::Terminate => state.closed.store(true, Ordering::Release),
            _ => {}
        }
    }
}
impl State {
    pub fn assessment(
        &self,
        input: &[u8],
        deadline: Option<Instant>,
    ) -> Result<(Condition, HostEvidence)> {
        let (condition, mut evidence) = assessment(input, deadline)?;
        if let HostEvidence::PreparationDeadline { pending, .. } = &mut evidence {
            *pending = *self
                .pending
                .lock()
                .map_err(|_| Error::failed("pending evidence unavailable"))?;
        }
        Ok((condition, evidence))
    }
}

pub(super) type Slot = Arc<Mutex<Option<ManagedTarget>>>;
#[derive(Default)]
pub(super) struct Attempt {
    pub slot: Slot,
    pub state: std::sync::OnceLock<Arc<State>>,
    pub active: AtomicBool,
    pub written: AtomicBool,
}

pub(crate) struct Grant<const SESSION: bool> {
    journal: Arc<Journal>,
    deadline: Option<Instant>,
    state: Arc<State>,
    enforced: Arc<Mutex<Option<(Enforcement, bool)>>>,
    slot: Slot,
    attempt: Option<Arc<Attempt>>,
}
pub(crate) type RequestGrant = Grant<false>;
pub(crate) type SessionGrant = Grant<true>;

impl<const SESSION: bool> Grant<SESSION> {
    pub(super) fn new(source: &Admission, attempt: Option<Arc<Attempt>>) -> Self {
        Self {
            journal: source.journal.clone(),
            deadline: source.deadline,
            state: source.state.clone(),
            enforced: source.enforced.clone(),
            slot: attempt
                .as_ref()
                .map_or_else(|| source.target.clone(), |a| a.slot.clone()),
            attempt,
        }
    }
    pub(crate) fn audit(&self) -> Arc<MemoryAuditRecorder> {
        self.journal.log.clone()
    }
    pub(crate) fn ensure_idle(&self) -> Result<()> {
        sharing::ensure_idle()
    }
    pub(crate) fn closed(&self) -> bool {
        match &self.attempt {
            Some(a) => {
                !a.active.load(Ordering::Acquire)
                    || a.state
                        .get()
                        .is_none_or(|s| s.closed.load(Ordering::Acquire))
            }
            None => self.state.closed.load(Ordering::Acquire),
        }
    }
    pub(crate) fn enforcement(&self) -> Option<Enforcement> {
        if self.attempt.is_some() {
            return None;
        }
        self.enforced.lock().ok()?.map(|(a, _)| a)
    }
    pub(crate) fn delivery(&self) -> Option<bool> {
        if self.attempt.is_some() {
            return None;
        }
        self.enforced.lock().ok()?.map(|(_, sent)| sent)
    }
    pub(crate) fn assessment(&self, input: &[u8]) -> Result<(Condition, HostEvidence)> {
        self.ensure_idle()?;
        if self.attempt.is_some() {
            // Governed deadlines are adjudicated by the original RTSP writer.
            assessment(input, None)
        } else {
            self.state.assessment(input, self.deadline)
        }
    }
    pub(crate) fn take(&self) -> Result<ManagedTarget> {
        self.ensure_idle()?;
        let mut slot = self
            .slot
            .try_lock()
            .map_err(|_| Error::failed("target busy"))?;
        let t = slot
            .as_ref()
            .ok_or_else(|| Error::invalid("target unavailable or consumed"))?;
        if self.closed()
            || (t.id().kind() == TargetKind::Session) != SESSION
            || (self.attempt.is_some() && !t.exchange_is_pending())
        {
            return Err(Error::invalid("target closed or wrong phase"));
        }
        Ok(slot.take().unwrap())
    }
}

impl RequestGrant {
    pub(crate) fn matches(&self, session: &SessionGrant) -> bool {
        Arc::ptr_eq(&self.journal, &session.journal)
    }
    pub(crate) fn can_activate(&self) -> Result<()> {
        self.ensure_idle()?;
        let allowed = match &self.attempt {
            Some(a) => a.written.load(Ordering::Acquire),
            None => !self.closed(),
        };
        if allowed {
            Ok(())
        } else {
            Err(Error::invalid("request not approved for activation"))
        }
    }
}
