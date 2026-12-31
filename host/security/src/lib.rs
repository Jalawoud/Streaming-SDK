#![doc = include_str!("../README.md")]
#[cfg(feature = "host-policies")]
pub mod callbacks;
mod chain;
#[cfg(feature = "host-policies")]
pub mod client;
mod combinations;
#[cfg(feature = "host-policies")]
pub mod session;
pub use chain::{
    Call, CallChain, CallSlot, Deferred, DeferredQueue, DeferredState, Exchange, Hop, Principal,
};
pub use combinations::{Combination, CombinationAction, matches_pair};

use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
pub use streaming_host_sdk::interfaces::{InterfaceError, Requirement};
pub use streaming_host_sdk::privileges::{
    EffectiveGrants, Level, NativeApproval, Operation, Request, WORKER_INTERFACE, WORKER_MAJOR,
};

/// The host classifies the operation. A higher level does not implicitly
/// acquire a grant, and some roles must run only as isolated User workers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    Ordinary,
    UserOnly,
    Admin,
    RootOnly,
}
impl Access {
    fn accepts(self, level: Level) -> bool {
        match self {
            Self::Ordinary => true,
            Self::UserOnly => level == Level::User,
            Self::Admin => matches!(level, Level::Admin | Level::Root),
            Self::RootOnly => level == Level::Root,
        }
    }
}

/// Host-selected deployment. Rotate the scope when changing the resources,
/// role or session which an approval covers. Reissue on each activation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub owner: String,
    pub scope: String,
    pub revision: u64,
}

/// One result at the point of use. No payload or plugin-controlled reason
/// enters the audit record. Treat these identifiers as private host data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Granted,
    Unapproved,
    WrongScope,
    Revoked,
}

#[derive(Debug)]
pub struct Event<'a> {
    pub binding: &'a Binding,
    pub level: Level,
    pub interface: &'a str,
    pub major: u16,
    pub operation: &'a str,
    pub decision: Decision,
    /// Empty for a direct activation check outside a call chain.
    pub chain: &'a [Hop],
    pub delegated: bool,
}

type Audit = Arc<dyn Fn(Event<'_>) + Send + Sync>;

/// Register exactly the capabilities this deployment can supply. No wildcard
/// or default service exists. A policy can issue independent activations.
#[derive(Default)]
pub struct Policy {
    operations: BTreeMap<Operation, Access>,
    combinations: Vec<Combination>,
    audit: Option<Audit>,
}

impl Policy {
    /// Add host rules before issuing grants. An invalid addition leaves the
    /// previous policy intact. Confirmations are never stored in the policy.
    pub fn restrict_combinations(&mut self, rules: &[Combination]) -> Result<(), InterfaceError> {
        let mut all = self.combinations.clone();
        all.extend_from_slice(rules);
        Combination::validate(&all)?;
        self.combinations = all;
        Ok(())
    }

    pub fn register(&mut self, operation: Operation, access: Access) -> Result<(), InterfaceError> {
        Requirement::new(&operation.interface, operation.major, 0)
            .validate_call(&operation.operation, "")?;
        if self.operations.contains_key(&operation) {
            return Err(InterfaceError::InvalidContract);
        }
        self.operations.insert(operation, access);
        Ok(())
    }

    /// Use a bounded, nonblocking sink. It receives no arguments or results.
    pub fn audit(&mut self, sink: impl Fn(Event<'_>) + Send + Sync + 'static) {
        self.audit = Some(Arc::new(sink));
    }

    /// Return the reviewable intersection even when required operations are
    /// unavailable. Activation below requires *all* mandatory operations.
    pub fn available(&self, request: &Request) -> Result<Vec<Operation>, InterfaceError> {
        request.validate()?;
        Ok(self
            .operations
            .iter()
            .filter(|(op, access)| {
                access.accepts(request.level)
                    && (request.required.contains(op) || request.optional.contains(op))
            })
            .map(|(op, _)| op.clone())
            .collect())
    }

    /// Issue a fresh, revocable grant set. The host must verify the package
    /// and the operator decision for this binding before calling this method.
    pub fn activate(
        &self,
        binding: Binding,
        request: &Request,
        approved: Vec<Operation>,
    ) -> Result<Mediator, InterfaceError> {
        self.activate_confirmed(binding, request, approved, &[])
    }

    /// Confirmations must come from the same operator decision as the grants.
    pub fn activate_confirmed(
        &self,
        binding: Binding,
        request: &Request,
        approved: Vec<Operation>,
        confirmed: &[String],
    ) -> Result<Mediator, InterfaceError> {
        let snapshot = EffectiveGrants::new(request.level, binding.revision, approved)?;
        self.issue(binding, request, Grants::Isolated(snapshot), confirmed)
    }

    /// Separate full-trust path. Native startup approval must already have
    /// been verified by the host. Only broker calls are governed here.
    pub fn activate_native(
        &self,
        scope: String,
        request: &Request,
        approval: NativeApproval,
    ) -> Result<Mediator, InterfaceError> {
        self.activate_native_confirmed(scope, request, approval, &[])
    }

    /// As with native approval itself, these restrictions cover broker calls only.
    pub fn activate_native_confirmed(
        &self,
        scope: String,
        request: &Request,
        approval: NativeApproval,
        confirmed: &[String],
    ) -> Result<Mediator, InterfaceError> {
        let binding = Binding {
            owner: approval.owner().to_owned(),
            revision: approval.revision(),
            scope,
        };
        self.issue(binding, request, Grants::Native(approval), confirmed)
    }

    fn issue(
        &self,
        binding: Binding,
        request: &Request,
        grants: Grants,
        confirmed: &[String],
    ) -> Result<Mediator, InterfaceError> {
        let available = self.available(request)?;
        if binding.owner.is_empty()
            || binding.scope.is_empty()
            || request.level != grants.level()
            || request
                .required
                .iter()
                .any(|op| !grants.operations().contains(op))
            || grants
                .operations()
                .iter()
                .any(|op| available.binary_search(op).is_err())
        {
            return Err(InterfaceError::Denied);
        }
        Combination::check(&self.combinations, grants.operations(), confirmed)?;
        Ok(Mediator(Arc::new(Live {
            binding,
            policy: grants
                .operations()
                .iter()
                .map(|op| (op.clone(), self.operations[op]))
                .collect(),
            grants,
            audit: self.audit.clone(),
            active: Arc::new(AtomicBool::new(true)),
            granted: AtomicU64::new(0),
            denied: AtomicU64::new(0),
        })))
    }
}

/// Read-only startup metadata. Copying this snapshot does not copy the live
/// mediator. Keep the latter on the host side of the private connection.
pub enum Grants {
    Isolated(EffectiveGrants),
    Native(NativeApproval),
}
impl Grants {
    pub fn level(&self) -> Level {
        match self {
            Self::Isolated(g) => g.level(),
            Self::Native(_) => Level::Root,
        }
    }
    pub fn operations(&self) -> &[Operation] {
        match self {
            Self::Isolated(g) => g.operations(),
            Self::Native(g) => g.operations(),
        }
    }
    fn allows(&self, interface: &str, major: u16, operation: &str) -> bool {
        match self {
            Self::Isolated(g) => g.allows(interface, major, operation),
            Self::Native(g) => g.allows(interface, major, operation),
        }
    }
}

struct Live {
    policy: BTreeMap<Operation, Access>,
    binding: Binding,
    grants: Grants,
    audit: Option<Audit>,
    active: Arc<AtomicBool>,
    granted: AtomicU64,
    denied: AtomicU64,
}

impl Drop for Live {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
    }
}

/// Clones share the same immutable approval and one-way revocation bit.
#[derive(Clone)]
pub struct Mediator(Arc<Live>);

impl Mediator {
    /// Bind ordinary callbacks selected by trusted host code. Never derive
    /// this list from a package or its replies. Worker channels and elevated
    /// operations require a separate reviewed policy.
    pub fn callbacks(
        owner: impl Into<String>,
        operations: impl IntoIterator<Item = Operation>,
    ) -> Result<Self, InterfaceError> {
        let mut policy = Policy::default();
        let mut required = Vec::new();
        for operation in operations {
            if operation.interface == WORKER_INTERFACE {
                return Err(InterfaceError::Denied);
            }
            policy.register(operation.clone(), Access::Ordinary)?;
            required.push(operation);
        }
        let binding = Binding {
            owner: owner.into(),
            scope: "callbacks".into(),
            revision: 1,
        };
        let request = Request {
            required,
            ..Request::default()
        };
        policy.activate(binding, &request, request.required.clone())
    }

    pub fn binding(&self) -> &Binding {
        &self.0.binding
    }
    pub fn grants(&self) -> &Grants {
        &self.0.grants
    }
    pub fn active(&self) -> bool {
        self.0.active.load(Ordering::Acquire)
    }
    pub fn revoke(&self) {
        self.0.active.store(false, Ordering::Release);
    }

    /// Evaluate immediately before an effect or data release. If a callback
    /// or queue intervenes, check again against the current target.
    pub fn check(&self, scope: &str, interface: &str, major: u16, operation: &str) -> Decision {
        let decision = if !self.active() {
            Decision::Revoked
        } else if scope != self.binding().scope {
            Decision::WrongScope
        } else if !self.grants().allows(interface, major, operation) {
            Decision::Unapproved
        } else {
            Decision::Granted
        };
        self.record(interface, major, operation, decision, &[], false);
        decision
    }

    fn record(
        &self,
        interface: &str,
        major: u16,
        operation: &str,
        decision: Decision,
        chain: &[Hop],
        delegated: bool,
    ) {
        let counter = if decision == Decision::Granted {
            &self.0.granted
        } else {
            &self.0.denied
        };
        counter.fetch_add(1, Ordering::Relaxed);
        if let Some(audit) = &self.0.audit {
            audit(Event {
                binding: self.binding(),
                level: self.grants().level(),
                interface,
                major,
                operation,
                decision,
                chain,
                delegated,
            });
        }
    }

    /// For a channel which is already bound exclusively to this deployment.
    pub fn allows(&self, interface: &str, major: u16, operation: &str) -> bool {
        self.check(&self.binding().scope, interface, major, operation) == Decision::Granted
            && self.active()
    }
    pub fn allows_worker(&self, operation: &str) -> bool {
        self.allows(WORKER_INTERFACE, WORKER_MAJOR, operation)
    }
    /// Only the host can dispatch. The callback gets the verified binding,
    /// never a caller ID from the payload.
    pub fn dispatch<T>(
        &self,
        scope: &str,
        operation: &Operation,
        apply: impl FnOnce(&Binding) -> T,
    ) -> Result<T, InterfaceError> {
        if self.check(
            scope,
            &operation.interface,
            operation.major,
            &operation.operation,
        ) != Decision::Granted
            || !self.active()
        {
            return Err(InterfaceError::Denied);
        }
        Ok(apply(self.binding()))
    }

    /// Keep a lease beside an already validated resource or processing plan.
    /// It cannot authorize a different operation or keep its issuer alive.
    pub fn lease(
        &self,
        scope: &str,
        interface: &str,
        major: u16,
        operation: &str,
    ) -> Option<Lease> {
        (self.check(scope, interface, major, operation) == Decision::Granted && self.active())
            .then(|| Lease(self.0.active.clone()))
    }

    pub fn counts(&self) -> Counts {
        Counts {
            granted: self.0.granted.load(Ordering::Relaxed),
            denied: self.0.denied.load(Ordering::Relaxed),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Counts {
    pub granted: u64,
    pub denied: u64,
}

#[derive(Clone)]
pub struct Lease(Arc<AtomicBool>);
impl Lease {
    pub fn active(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// How a trusted host assembled a caller's routes. A signed activation
/// narrows the configured grants. Never choose this from request data.
#[cfg(feature = "host-policies")]
pub enum Caller<'a> {
    Configured,
    Reviewed(&'a Mediator),
}

#[cfg(feature = "host-policies")]
impl Caller<'_> {
    /// Apply the route, owner and activation checks before any layer runs.
    /// None is discovery only. The reserved worker interface is never RPC.
    pub fn permits_service(
        &self,
        owner: &str,
        routes: &[Operation],
        interface: &Requirement,
        operation: Option<&str>,
    ) -> bool {
        if owner.is_empty() || interface.id == WORKER_INTERFACE || interface.validate().is_err() {
            return false;
        }
        routes.iter().any(|grant| {
            grant.interface == interface.id
                && grant.major == interface.major
                && operation.is_none_or(|op| op == grant.operation)
                && match self {
                    Self::Configured => true,
                    Self::Reviewed(mediator) => {
                        mediator.binding().owner == owner
                            && mediator.allows(&grant.interface, grant.major, &grant.operation)
                    }
                }
        })
    }
}

/// Authority over a particular provider's settings, supplied by the host.
/// A configured provider can require a higher floor than its owning plugin.
#[cfg(feature = "host-policies")]
pub struct SettingsTarget<'a> {
    pub owner: &'a str,
    pub minimum: Level,
    pub edits: streaming_host_sdk::settings::PeerEdits,
}

#[cfg(feature = "host-policies")]
impl SettingsTarget<'_> {
    /// Apply the live field classification to the entire call path.
    pub fn access(&self) -> Option<Access> {
        use streaming_host_sdk::settings::PeerEdits;
        match (self.minimum, self.edits) {
            (_, PeerEdits::Deny) => None,
            (Level::Root, _) => Some(Access::RootOnly),
            (Level::Admin, _) | (_, PeerEdits::AdminOnly) => Some(Access::Admin),
            _ => Some(Access::Ordinary),
        }
    }
}

#[cfg(feature = "host-policies")]
impl Caller<'_> {
    /// Consent and classification only narrow a caller's exact field grant.
    /// Use the live provider bound to the requested interface and major.
    pub fn permits_edit(
        &self,
        owner: &str,
        routes: &[Operation],
        interface: &Requirement,
        operation: &str,
        target: SettingsTarget<'_>,
    ) -> bool {
        use streaming_host_sdk::settings::peer;
        if target.owner.is_empty() || target.owner == owner || peer::field(operation).is_none() {
            return false;
        }
        let level = match self {
            Self::Reviewed(mediator) => mediator.grants().level(),
            // Configured calls have no reviewed elevation.
            Self::Configured => Level::User,
        };
        target.access().is_some_and(|floor| floor.accepts(level))
            && self.permits_service(owner, routes, interface, Some(operation))
    }
}
