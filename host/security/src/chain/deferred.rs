//! One host-owned operation survives a *successful* direct request. Keep the
//! job on the trusted side. Its payload must include the exact resource.
use super::*;
use std::num::NonZeroUsize;
use streaming_host_sdk::interfaces::DeferredId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeferredState {
    Pending,
    Ready,
    Cancelled,
}

/// Non-cloneable, non-serializable, and consumed even if dispatch fails.
/// Dropping the host's queue cancels all outstanding jobs.
#[must_use]
pub struct Deferred<T> {
    source: CallChain,
    effect: Operation,
    expires: Instant,
    floor: Access,
    payload: T,
}

/// One bounded queue per private connection. The host generates a fresh ID
/// and takes the job under its lock, then releases the lock before dispatch.
pub struct DeferredQueue<T> {
    limit: NonZeroUsize,
    jobs: Vec<(DeferredId, Deferred<T>)>,
}

impl<T> DeferredQueue<T> {
    pub fn new(limit: NonZeroUsize) -> Self {
        Self {
            limit,
            jobs: Vec::new(),
        }
    }

    pub fn push(&mut self, id: DeferredId, job: Deferred<T>) -> Result<(), InterfaceError> {
        self.jobs
            .retain(|(_, j)| j.state() != DeferredState::Cancelled);
        if job.state() == DeferredState::Cancelled {
            return Err(InterfaceError::Denied);
        }
        if self.jobs.len() >= self.limit.get()
            || self.jobs.iter().any(|(key, current)| {
                *key == id
                    || (current.effect == job.effect
                        && Arc::ptr_eq(&current.source.hops, &job.source.hops))
            })
        {
            return Err(InterfaceError::Busy);
        }
        self.jobs.push((id, job));
        Ok(())
    }

    /// Early requests can retry after the handler returns. All other
    /// attempts consume the receipt, including a cancelled or expired job.
    pub fn take(&mut self, id: DeferredId) -> Result<Deferred<T>, InterfaceError> {
        let index = self
            .jobs
            .iter()
            .position(|(key, _)| *key == id)
            .ok_or(InterfaceError::Denied)?;
        if self.jobs[index].1.state() == DeferredState::Pending {
            return Err(InterfaceError::Busy);
        }
        Ok(self.jobs.swap_remove(index).1)
    }
}

impl CallChain {
    pub fn is_deferred(&self) -> bool {
        self.deferred
    }

    /// Re-read durable approvals after waiting. Never substitute a later
    /// activation or refresh the authority of a revoked principal.
    pub fn refresh(&self) -> bool {
        self.active()
            && self.hops.iter().all(|hop| match hop.principal.0.as_ref() {
                Identity::Reviewed(_, Some(refresh), _) => refresh(),
                _ => true,
            })
            && self.active()
    }

    /// A separate, explicit host decision. Match origin, entry, receiver,
    /// effect, and resource against a deferred policy before calling this.
    /// The deadline is host-selected and starts at submission.
    pub fn defer<T>(
        &self,
        scope: &str,
        effect: &Operation,
        expires: Instant,
        payload: T,
    ) -> Result<Deferred<T>, InterfaceError> {
        self.retain_request(scope, effect, expires, Access::Admin, payload)
    }

    /// Retain an already approved User service request from a direct entry
    /// on the same principal. Neither a privileged delegation nor a forwarded
    /// call can acquire this authority. The host must still approve the
    /// specific entry, effect, peer and lifetime at submission and dispatch.
    pub fn defer_user<T>(
        &self,
        scope: &str,
        effect: &Operation,
        expires: Instant,
        payload: T,
    ) -> Result<Deferred<T>, InterfaceError> {
        if !Arc::ptr_eq(&self.origin().0, &self.actor().0)
            || self.check(scope, effect, Access::UserOnly) != Decision::Granted
        {
            return Err(InterfaceError::Denied);
        }
        self.retain_request(scope, effect, expires, Access::UserOnly, payload)
    }

    fn retain_request<T>(
        &self,
        scope: &str,
        effect: &Operation,
        expires: Instant,
        floor: Access,
        payload: T,
    ) -> Result<Deferred<T>, InterfaceError> {
        if self.deferred
            || self.hops.len() != 2
            || self.hops[1].open.is_none()
            || effect.interface == WORKER_INTERFACE
            || effect.operation.starts_with(peer::PREFIX)
            || !self.active()
        {
            return Err(InterfaceError::Denied);
        }
        let job = Deferred {
            source: self.clone(),
            effect: effect.clone(),
            expires,
            floor,
            payload,
        };
        // Verify the entry and receiver grants without extending the live
        // request or adding the deferred effect to its ordinary permissions.
        drop(job.authorize(scope)?);
        if !self.active() {
            return Err(InterfaceError::Denied);
        }
        Ok(job)
    }
}

impl<T> Deferred<T> {
    pub fn source(&self) -> &CallChain {
        &self.source
    }

    pub fn effect(&self) -> &Operation {
        &self.effect
    }

    pub fn state(&self) -> DeferredState {
        let source = &self.source;
        if Instant::now() >= self.expires
            || source
                .hops
                .iter()
                .any(|hop| hop.principal.review().is_some_and(|m| !m.active()))
        {
            return DeferredState::Cancelled;
        }
        match source.hops[1]
            .open
            .as_ref()
            .unwrap()
            .load(Ordering::Acquire)
        {
            COMPLETED => DeferredState::Ready,
            OPEN if source.deadline.is_none_or(|end| Instant::now() < end) => {
                DeferredState::Pending
            }
            _ => DeferredState::Cancelled,
        }
    }

    fn authorize(&self, scope: &str) -> Result<Call, InterfaceError> {
        let recipient = &self.source.hops[1];
        let mut call = CallChain::start(self.source.origin().clone()).enter(
            recipient.entry.as_ref().unwrap(),
            recipient.principal.clone(),
            Some(self.expires),
        )?;
        call.delegate(scope, &self.effect)?;
        call.chain.deferred = true;
        if call.chain.check(scope, &self.effect, self.floor) != Decision::Granted {
            return Err(InterfaceError::Denied);
        }
        Ok(call)
    }

    /// Remove from the queue before calling. The host checks live policy
    /// and the current resource in `permitted`. Only dispatch sees the saved
    /// arguments. All copies of its restricted chain expire on return.
    pub fn run<R>(
        self,
        receiver: &Principal,
        scope: &str,
        permitted: impl FnOnce(&CallChain, &Operation) -> bool,
        dispatch: impl FnOnce(&CallChain, &Operation, T) -> Result<R, InterfaceError>,
    ) -> Result<R, InterfaceError> {
        if !Arc::ptr_eq(&receiver.0, &self.source.actor().0)
            || self.state() != DeferredState::Ready
            || !permitted(&self.source, &self.effect)
        {
            return Err(InterfaceError::Denied);
        }
        let call = self.authorize(scope)?;
        let reply = dispatch(call.chain(), &self.effect, self.payload)?;
        if !call.chain.refresh() {
            return Err(InterfaceError::Denied);
        }
        Ok(reply)
    }
}
