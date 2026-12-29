//! Host-owned attribution across synchronous dispatch, queues and callbacks.
//! No part of a chain is reconstructed from a plugin's message.
use super::{
    Access, Binding, Decision, InterfaceError, Level, Mediator, Operation, WORKER_INTERFACE,
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::Instant,
};
use streaming_host_sdk::{privileges::FileAction, settings::peer};

const MAX_DEPTH: usize = 32;
const OPEN: u8 = 0;
const COMPLETED: u8 = 1;
const CANCELLED: u8 = 2;
mod deferred;
pub use deferred::{Deferred, DeferredQueue, DeferredState};

/// The host binds one of these to an authenticated channel. Configured
/// identities have ordinary authority only, even if their name looks elevated.
#[derive(Clone)]
pub struct Principal(Arc<Identity>);

enum Identity {
    Reviewed(
        Mediator,
        Option<Box<dyn Fn() -> bool + Send + Sync>>,
        BTreeMap<Operation, String>,
    ),
    Configured(Binding, Vec<Operation>),
}

impl std::fmt::Debug for Principal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Principal")
            .field("binding", self.binding())
            .field("level", &self.level())
            .finish()
    }
}

impl Principal {
    pub fn reviewed(approval: &Mediator) -> Self {
        Self(Arc::new(Identity::Reviewed(
            approval.clone(),
            None,
            BTreeMap::new(),
        )))
    }

    /// Bind the durable permission check for this exact activation. Ordinary
    /// dispatch remains in-memory. Deferred work checks both original reviews.
    pub fn reviewed_with_refresh(
        approval: &Mediator,
        refresh: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(Identity::Reviewed(
            approval.clone(),
            Some(Box::new(refresh)),
            BTreeMap::new(),
        )))
    }

    /// Bind an approved file operation to the trusted broker's pinned resource
    /// before publishing the principal. Use FileSet::operation_scope or an
    /// equivalent opaque identity including the actual file ID and mode.
    /// Never use the worker's alias or a caller-supplied path as the scope.
    pub fn with_file_scope(
        mut self,
        operation: &Operation,
        scope: &str,
    ) -> Result<Self, InterfaceError> {
        if !is_file(operation) || scope.is_empty() || scope.len() > 8192 || !self.grants(operation)
        {
            return Err(InterfaceError::Denied);
        }
        let Some(Identity::Reviewed(approval, _, scopes)) = Arc::get_mut(&mut self.0) else {
            return Err(InterfaceError::Denied);
        };
        if !approval.active() || scopes.contains_key(operation) {
            return Err(InterfaceError::Denied);
        }
        scopes.insert(operation.clone(), scope.to_owned());
        Ok(self)
    }

    fn file_scope(&self, operation: &Operation) -> Option<&str> {
        match self.0.as_ref() {
            Identity::Reviewed(_, _, scopes) => scopes.get(operation).map(String::as_str),
            Identity::Configured(..) => None,
        }
    }

    pub fn configured(owner: &str, routes: &[Operation]) -> Self {
        Self(Arc::new(Identity::Configured(
            Binding {
                owner: owner.into(),
                scope: "configured".into(),
                revision: 0,
            },
            routes.to_vec(),
        )))
    }

    pub fn binding(&self) -> &Binding {
        match self.0.as_ref() {
            Identity::Reviewed(m, ..) => m.binding(),
            Identity::Configured(binding, _) => binding,
        }
    }

    pub fn level(&self) -> Level {
        self.review().map_or(Level::User, |m| m.grants().level())
    }

    pub fn is_reviewed(&self) -> bool {
        self.review().is_some()
    }

    fn review(&self) -> Option<&Mediator> {
        match self.0.as_ref() {
            Identity::Reviewed(m, ..) => Some(m),
            Identity::Configured(..) => None,
        }
    }

    fn grants(&self, op: &Operation) -> bool {
        match self.0.as_ref() {
            Identity::Reviewed(m, ..) => m.grants().allows(&op.interface, op.major, &op.operation),
            Identity::Configured(_, routes) => {
                op.interface != WORKER_INTERFACE && routes.contains(op)
            }
        }
    }
}

fn is_file(operation: &Operation) -> bool {
    operation.interface == WORKER_INTERFACE && FileAction::parse(&operation.operation).is_some()
}

/// Read-only audit metadata. An entry describes the operation that reached
/// this participant. The origin has no incoming operation.
#[derive(Clone, Debug)]
pub struct Hop {
    pub principal: Principal,
    pub entry: Option<Operation>,
    open: Option<Arc<AtomicU8>>,
}

/// A clone can move to another thread but cannot extend the dispatch lifetime.
#[derive(Clone)]
pub struct CallChain {
    hops: Arc<[Hop]>,
    deadline: Option<Instant>,
    delegated: Vec<Operation>,
    deferred: bool,
}

/// Retain this on the host until the invocation finishes or is cancelled.
/// Dropping it closes all copies of this context and their descendants.
#[must_use]
pub struct Call {
    chain: CallChain,
    open: Arc<AtomicU8>,
}

impl Drop for Call {
    fn drop(&mut self) {
        self.close();
    }
}

impl Call {
    fn close(&self) {
        let _ = self
            .open
            .compare_exchange(OPEN, CANCELLED, Ordering::AcqRel, Ordering::Acquire);
    }

    /// Close a successfully fulfilled request. Any other exit cancels its
    /// queued work. Even successful completion invalidates the live chain.
    pub fn complete(self) {
        self.mark_complete();
    }

    fn mark_complete(&self) {
        if self.chain.active() {
            self.open.store(COMPLETED, Ordering::Release);
        }
    }

    pub fn chain(&self) -> &CallChain {
        &self.chain
    }

    /// Authorize a single, direct, host-selected edge for this invocation
    /// and this exact activation. Never derive an exception from a reply.
    /// It neither supplies the receiver's grant nor follows a further call.
    pub fn delegate(&mut self, scope: &str, effect: &Operation) -> Result<(), InterfaceError> {
        let chain = &mut self.chain;
        let actor = chain.actor();
        if chain.deferred
            || chain.hops.len() != 2
            || !chain.active()
            || actor.review().is_none()
            || actor.binding().scope != scope
            || !actor.grants(effect)
            || is_file(effect)
            || effect.operation.starts_with(peer::PREFIX)
            || !chain.origin().grants(chain.hops[1].entry.as_ref().unwrap())
        {
            return Err(InterfaceError::Denied);
        }
        if !chain.delegated.contains(effect) {
            chain.delegated.push(effect.clone());
        }
        Ok(())
    }
}

impl CallChain {
    /// Only use at a real ingress. A missing parent on a serving channel
    /// must be denied, never replaced with a fresh origin.
    pub fn start(origin: Principal) -> Self {
        Self {
            hops: Arc::from([Hop {
                principal: origin,
                entry: None,
                open: None,
            }]),
            deadline: None,
            delegated: vec![],
            deferred: false,
        }
    }

    pub fn hops(&self) -> &[Hop] {
        &self.hops
    }

    pub fn origin(&self) -> &Principal {
        &self.hops[0].principal
    }

    pub fn actor(&self) -> &Principal {
        self.hops
            .iter()
            .rev()
            .find(|hop| hop.open.is_some())
            .map_or_else(|| self.origin(), |hop| &hop.principal)
    }

    pub fn active(&self) -> bool {
        self.deadline.is_none_or(|end| Instant::now() < end)
            && self.hops.iter().all(|hop| {
                !hop.principal.binding().owner.is_empty()
                    && hop.principal.review().is_none_or(Mediator::active)
                    && hop
                        .open
                        .as_ref()
                        .is_none_or(|open| open.load(Ordering::Acquire) == OPEN)
            })
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    /// Retain the verified source of a callback result or transformation.
    /// It may restrict subsequent effects, but cannot become the actor or
    /// keep a delegated exception alive.
    pub fn contributed(
        &self,
        entry: &Operation,
        source: Principal,
    ) -> Result<Self, InterfaceError> {
        self.append(entry, source, None, None)
    }

    /// Enter an already authorized route or continuation. Include every
    /// intervening layer even when the wire caller stays the same.
    pub fn enter(
        &self,
        entry: &Operation,
        receiver: Principal,
        deadline: Option<Instant>,
    ) -> Result<Call, InterfaceError> {
        let open = Arc::new(AtomicU8::new(OPEN));
        let chain = self.append(entry, receiver, deadline, Some(open.clone()))?;
        Ok(Call { chain, open })
    }

    fn append(
        &self,
        entry: &Operation,
        receiver: Principal,
        deadline: Option<Instant>,
        open: Option<Arc<AtomicU8>>,
    ) -> Result<Self, InterfaceError> {
        if self.deferred && !self.delegated.is_empty() && (open.is_none() || !self.delegated(entry))
        {
            return Err(InterfaceError::Denied);
        }
        if self.hops.len() >= MAX_DEPTH {
            return Err(InterfaceError::LimitExceeded);
        }
        let mut hops = self.hops.to_vec();
        hops.push(Hop {
            principal: receiver,
            entry: Some(entry.clone()),
            open,
        });
        let chain = Self {
            hops: hops.into(),
            deadline: self.deadline.into_iter().chain(deadline).min(),
            delegated: vec![],
            deferred: self.deferred,
        };
        if !chain.active() {
            return Err(InterfaceError::Denied);
        }
        Ok(chain)
    }

    /// Check the exact effect at use, including after a queue or callback.
    /// The host may raise the floor for a concrete resource or setting.
    /// Ordinary methods can use their own ordinary dependencies. Privileged
    /// effects and peer edits require the full path's authority by default.
    pub fn check(&self, scope: &str, op: &Operation, floor: Access) -> Decision {
        let actor = self.actor();
        let policy = actor
            .review()
            .and_then(|m| m.0.policy.get(op))
            .copied()
            .unwrap_or(Access::Ordinary);
        let sensitive = matches!(floor, Access::Admin | Access::RootOnly)
            || matches!(policy, Access::Admin | Access::RootOnly)
            || op.interface == WORKER_INTERFACE
            || op.operation.starts_with(peer::PREFIX);
        let delegated = self.delegated.contains(op);
        let permits = |who: &Principal| {
            floor.accepts(who.level()) && policy.accepts(who.level()) && who.grants(op)
        };
        let decision = if !self.active() || (self.deferred && !self.refresh()) {
            Decision::Revoked
        } else if scope != actor.binding().scope {
            Decision::WrongScope
        } else if (self.deferred && !self.delegated.is_empty() && !delegated)
            || !permits(actor)
            || (sensitive && !delegated && !self.hops.iter().all(|hop| permits(&hop.principal)))
        {
            Decision::Unapproved
        } else if is_file(op)
            && actor.file_scope(op).is_none_or(|resource| {
                self.hops
                    .iter()
                    .any(|hop| hop.principal.file_scope(op) != Some(resource))
            })
        {
            Decision::WrongScope
        } else {
            Decision::Granted
        };
        if let Some(m) = actor.review() {
            m.record(
                &op.interface,
                op.major,
                &op.operation,
                decision,
                self.hops(),
                delegated,
            );
        }
        if decision == Decision::Granted && !self.active() {
            return Decision::Revoked;
        }
        decision
    }

    pub fn delegated(&self, op: &Operation) -> bool {
        self.delegated.contains(op)
    }
}

/// Pair one serialized endpoint with its outbound broker. A key is only a
/// reference into this slot. Transporting one never transports authority.
pub struct CallSlot<K> {
    principal: Principal,
    current: std::sync::Mutex<Option<(K, CallChain)>>,
}

impl<K: Eq + Copy> CallSlot<K> {
    pub fn new(principal: Principal) -> Self {
        Self {
            principal,
            current: Default::default(),
        }
    }

    pub fn principal(&self) -> &Principal {
        &self.principal
    }

    /// Do not service an unrelated background request inside another call.
    pub fn idle(&self) -> bool {
        self.current.lock().is_ok_and(|current| current.is_none())
    }

    /// Supply a fresh, unpredictable key. Retain the exchange until the
    /// reply arrives, or drop it on cancellation, error or timeout.
    pub fn bind(&self, key: K, call: Call) -> Result<Exchange<'_, K>, InterfaceError> {
        if !Arc::ptr_eq(&self.principal.0, &call.chain.actor().0) || !call.chain.active() {
            return Err(InterfaceError::Denied);
        }
        let mut current = self.current.lock().map_err(|_| InterfaceError::Denied)?;
        if current.is_some() {
            return Err(InterfaceError::Busy);
        }
        *current = Some((key, call.chain.clone()));
        Ok(Exchange {
            slot: self,
            call,
            key,
        })
    }

    /// Resolve after reading the complete request. Recheck the returned
    /// context at the effect even if lookup succeeded before queueing.
    pub fn resolve(&self, key: Option<K>) -> Result<CallChain, InterfaceError> {
        let key = key.ok_or(InterfaceError::Denied)?;
        self.current
            .lock()
            .map_err(|_| InterfaceError::Denied)?
            .as_ref()
            .filter(|(expected, chain)| key == *expected && chain.active())
            .map(|(_, chain)| chain.clone())
            .ok_or(InterfaceError::Denied)
    }
}

#[must_use]
pub struct Exchange<'a, K> {
    slot: &'a CallSlot<K>,
    call: Call,
    key: K,
}

impl<K: Copy> Exchange<'_, K> {
    /// Use only for a verified successful response, before the deadline.
    pub fn complete(self) {
        self.call.mark_complete();
    }

    pub fn key(&self) -> K {
        self.key
    }
    pub fn chain(&self) -> &CallChain {
        self.call.chain()
    }
}

impl<K> Drop for Exchange<'_, K> {
    fn drop(&mut self) {
        self.call.close();
        self.slot
            .current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }
}
