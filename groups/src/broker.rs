//! This registry is scoped to one activation. A worker can name an API,
//! never its caller, the next worker, a host path or a replacement policy.
mod deferred;
pub(crate) mod port;
use super::*;
use crate::{
    review::{Approval, Data, Schema, Unit},
    transport::Process,
};
use std::collections::VecDeque;
use streaming_sandbox::protocol::interfaces::DeferredId;
use streaming_sandbox::{Snapshot, files::FileSet};

#[derive(Clone)]
pub(super) struct Ticket {
    until: Instant,
    cancelled: Arc<AtomicBool>,
}
impl Ticket {
    fn active(&self) -> bool {
        !self.cancelled.load(Ordering::Acquire) && Instant::now() < self.until
    }
}

struct InFlight {
    ticket: Ticket,
    key: worker::CallId,
    direct: bool,
}

/// The aggregate has the exact authority of *every* member. Revoking any
/// individual installation retires the unit, including all queued actions.
#[derive(Clone)]
pub(super) struct Lease {
    actor: Mediator,
    members: Vec<Approval>,
    current: Arc<Mutex<Option<InFlight>>>,
    closing: Arc<AtomicBool>,
}

impl Lease {
    fn live_scope(&self) -> bool {
        self.active()
            && self.current.lock().is_ok_and(|current| {
                current
                    .as_ref()
                    .is_none_or(|job| Instant::now() < job.ticket.until)
            })
    }

    /// Every participant belongs to the same immutable group review.
    /// Recheck all per-hop leases and read that review (including every
    /// installation) exactly once per authorization boundary.
    fn check_exchange(&self, chain: &CallChain, ticket: &Ticket) -> bool {
        ticket.active()
            && !self.closing.load(Ordering::Acquire)
            && chain.refresh()
            && self.refresh()
            && chain.active()
            && ticket.active()
            && !self.closing.load(Ordering::Acquire)
    }
}

impl Supervision for Lease {
    fn unit_scope(&self) -> Option<&str> {
        Some(&self.actor.binding().scope)
    }
    fn owner(&self) -> Option<&str> {
        Some(&self.actor.binding().owner)
    }
    fn snapshot(&self) -> Snapshot<'_> {
        match self.actor.grants() {
            Grants::Isolated(g) => Snapshot::Isolated(g),
            Grants::Native(_) => unreachable!("only User approvals are admitted"),
        }
    }
    fn active(&self) -> bool {
        self.actor.active() && self.members.iter().all(Approval::active)
    }
    fn refresh(&self) -> bool {
        // Even if no caller remains to await a stalled worker, the
        // supervisor tears down its pipes when the absolute deadline passes.
        self.live_scope() && self.members[0].refresh() && self.live_scope()
    }
    fn stop(&self) {
        self.actor.revoke();
        for member in &self.members {
            member.stop();
        }
    }
}

struct Rate(Instant, usize);
impl Rate {
    fn charge(&mut self) -> Answer<()> {
        if self.0.elapsed() >= Duration::from_secs(1) {
            *self = Self(Instant::now(), 0);
        }
        if self.1 == 512 {
            return Err(Fault::Busy);
        }
        self.1 += 1;
        Ok(())
    }
}

/// One live grant, one private pipe, one authenticated call at a time.
pub(super) struct Endpoint {
    pub lease: Lease,
    slot: CallSlot<worker::CallId>,
    rate: Mutex<Rate>,
    data: Data,
    reads_files: bool,
    targets: BTreeSet<(String, u16)>,
    deferred: deferred::Deferred,
}

impl Endpoint {
    fn new(unit: &Unit, index: usize) -> Result<Self, Error> {
        let first = &unit.members[0];
        let members: Vec<_> = unit.members.iter().map(|m| m.approval.clone()).collect();
        let actor = if members.len() == 1 {
            first.approval.mediator.clone()
        } else {
            let operations = first.approval.mediator.grants().operations().to_vec();
            let mut policy = Policy::default();
            for operation in &operations {
                policy.register(operation.clone(), Access::UserOnly)?;
            }
            let binding = Binding {
                owner: format!("trust-unit.{index}"),
                scope: first.authority.clone(),
                revision: first.approval.mediator.binding().revision,
            };
            policy.activate(
                binding,
                &Request {
                    required: operations.clone(),
                    ..Default::default()
                },
                operations,
            )?
        };
        let lease = Lease {
            actor,
            members,
            current: Arc::default(),
            closing: Arc::default(),
        };
        let check = lease.clone();
        let mut principal = Principal::reviewed_with_refresh(&lease.actor, move || {
            !check.closing.load(Ordering::Acquire) && check.live_scope()
        });
        for operation in unit.files.operations() {
            principal = principal.with_file_scope(
                operation,
                unit.files.operation_scope(operation).ok_or(Fault::Denied)?,
            )?;
        }
        Ok(Self {
            lease,
            slot: CallSlot::new(principal),
            rate: Mutex::new(Rate(Instant::now(), 0)),
            data: unit.data,
            reads_files: !unit.files.operations().is_empty(),
            targets: unit.peer_interfaces.clone(),
            deferred: deferred::Deferred::new(unit.deferred.clone()),
        })
    }

    fn charge(&self) -> Answer<()> {
        self.rate.lock().map_err(|_| Fault::Unavailable)?.charge()
    }

    fn sends_to(&self, other: &Self) -> bool {
        // A recipient can itself be a source on the next edge. Treat a
        // configured receiver as sensitive for the whole activation.
        !(self.reads_files || self.data.receive_file_data)
            || (self.data.send_file_data && other.data.receive_file_data)
    }

    fn current(&self, private: bool) -> Answer<(CallChain, Ticket)> {
        let (ticket, key) = {
            let current = self.lease.current.lock().map_err(|_| Fault::Unavailable)?;
            let job = current
                .as_ref()
                .filter(|job| job.ticket.active() && (!private || job.direct))
                .ok_or(Fault::Denied)?;
            (job.ticket.clone(), job.key)
        };
        // State uses the original private channel without a wire call ID.
        // Only a direct application invocation can use it. Other operations
        // MUST carry the active scoped protocol's unexpired exchange ID.
        let chain = self.slot.resolve(if private {
            Some(key)
        } else {
            worker::CallId::current()
        })?;
        if !self.lease.check_exchange(&chain, &ticket) {
            return Err(Fault::Denied);
        }
        Ok((chain, ticket))
    }

    pub fn private_state(&self) -> bool {
        self.charge().is_ok() && self.current(true).is_ok() && self.lease.allows_worker("state")
    }

    pub fn files(self: &Arc<Self>, files: FileSet) -> FileSet {
        let endpoint = self.clone();
        files.with_authorizer(move |operation| {
            endpoint.charge().is_ok()
                && endpoint.current(false).is_ok_and(|(chain, ticket)| {
                    chain.check(
                        &endpoint.lease.actor.binding().scope,
                        operation,
                        Access::UserOnly,
                    ) == streaming_security::Decision::Granted
                        && ticket.active()
                })
        })
    }

    pub fn execute(
        &self,
        job: &Job,
        wire: &mut (impl std::io::Read + std::io::Write),
    ) -> ReportedCall<String> {
        let actual = self.slot.principal().clone();
        let source = job
            .parent
            .clone()
            .unwrap_or_else(|| CallChain::start(actual.clone()));
        if !self.lease.check_exchange(&source, &job.ticket) {
            return Err(Fault::Denied);
        }
        let call = source.enter(&job.entry, actual, Some(job.ticket.until))?;
        let key = worker::CallId::new(nonce()?);
        let exchange = self.slot.bind(key, call)?;
        {
            let mut current = self.lease.current.lock().map_err(|_| Fault::Unavailable)?;
            *current = Some(InFlight {
                ticket: job.ticket.clone(),
                key,
                direct: job.parent.is_none(),
            });
        }
        let request = worker::Invocation {
            caller: if job.parent.is_none() {
                "application".into()
            } else {
                source.actor().binding().owner.clone()
            },
            operation: job.method.clone(),
            payload: job.payload.clone(),
        };
        let result = worker::exchange_scoped(wire, request, Some(key));
        self.lease
            .current
            .lock()
            .map_err(|_| Fault::Unavailable)?
            .take();
        if Instant::now() >= job.ticket.until {
            self.lease.stop();
            return Err(Fault::Unavailable);
        }
        let reply = result.map_err(|_| {
            self.lease.stop();
            Fault::Unavailable
        })?;
        if !self.lease.check_exchange(exchange.chain(), &job.ticket) {
            return Err(Fault::Denied);
        }
        if reply.decision.check_result(reply.result.is_ok()).is_err()
            || reply
                .result
                .as_ref()
                .is_ok_and(|bytes| serde_json::from_str::<serde_json::Value>(bytes).is_err())
        {
            self.lease.stop();
            return Err(Fault::InvalidPayload);
        }
        if reply.result.is_ok() {
            exchange.complete();
        }
        Ok(reply)
    }
}

pub(super) struct Job {
    parent: Option<CallChain>,
    entry: Operation,
    method: String,
    payload: String,
    ticket: Ticket,
    pub result: mpsc::SyncSender<ReportedCall<String>>,
}

struct Record {
    source: usize,
    event: extensions::Event<String>,
}
struct Topic {
    capacity: usize,
    schema: Schema,
    active: Option<usize>,
    // A shared sequence number and a bounded ring reveal publication and
    // eviction even when we filter a particular payload. Reject confidential
    // writes before they can advance any unapproved reader or writer's cursor.
    uncleared: Vec<usize>,
    events: Mutex<VecDeque<Record>>,
}

struct Route {
    index: usize,
    descriptor: Descriptor,
    entries: Vec<String>,
}

struct Peer {
    endpoint: Arc<Endpoint>,
    process: Process,
}

struct Registry {
    peers: Vec<Peer>,
    members: BTreeMap<String, usize>,
    routes: BTreeMap<(String, u16), Route>,
    topics: BTreeMap<String, Topic>,
    ports: Vec<port::Port>,
}

impl Registry {
    fn route(&self, api: &Requirement) -> Answer<&Route> {
        api.validate()?;
        let route = self
            .routes
            .get(&(api.id.clone(), api.major))
            .ok_or(Fault::MissingProvider)?;
        if api.min_minor > route.descriptor.minor {
            return Err(Fault::IncompatibleVersion);
        }
        if !self.peers[route.index].endpoint.lease.active() {
            return Err(Fault::Unavailable);
        }
        Ok(route)
    }

    fn submit(
        &self,
        route: &Route,
        entry: Operation,
        payload: &str,
        parent: Option<CallChain>,
        ticket: Ticket,
    ) -> Answer<Pending> {
        if !ticket.active() {
            return Err(Fault::Unavailable);
        }
        let peer = &self.peers[route.index];
        let lease = &peer.endpoint.lease;
        if !lease.active() {
            return Err(Fault::Unavailable);
        }
        if parent.as_ref().is_some_and(|chain| {
            chain
                .hops()
                .iter()
                .any(|hop| hop.principal.binding() == lease.actor.binding())
        }) {
            return Err(Fault::Busy);
        }
        if !route.descriptor.operations.contains(&entry.operation) {
            return Err(Fault::UnknownOperation);
        }
        let method = if lease.members.len() > 1 {
            unit_key::operation(&route.descriptor, &entry.operation)
        } else {
            entry.operation.clone()
        };
        let (result, reply) = mpsc::sync_channel(1);
        peer.endpoint.charge()?;
        peer.process.submit(Job {
            parent,
            entry,
            method,
            payload: payload.into(),
            ticket: ticket.clone(),
            result,
        })?;
        Ok(Pending {
            reply,
            ticket,
            lease: lease.clone(),
            consumed: false,
            max_response: usize::MAX,
        })
    }

    fn event(&self, index: usize, method: &str, payload: &str, ticket: &Ticket) -> Answer<String> {
        let (verb, name) = method.split_once('.').ok_or(Fault::UnknownOperation)?;
        let topic = self.topics.get(name).ok_or(Fault::UnknownOperation)?;
        let endpoint = &self.peers[index].endpoint;
        let mut events = topic.events.lock().map_err(|_| Fault::Unavailable)?;
        if !ticket.active() || !endpoint.lease.active() {
            return Err(Fault::Denied);
        }
        match verb {
            "publish" if topic.active.is_none() => {
                if !topic.schema.accepts(payload) {
                    return Err(Fault::InvalidPayload);
                }
                if (endpoint.reads_files || endpoint.data.receive_file_data)
                    && (!endpoint.data.send_file_data
                        || topic
                            .uncleared
                            .iter()
                            .any(|participant| *participant != index))
                {
                    return Err(Fault::Denied);
                }
                let sequence = events
                    .back()
                    .map_or(0, |r| r.event.sequence)
                    .checked_add(1)
                    .ok_or(Fault::LimitExceeded)?;
                if events.len() >= topic.capacity {
                    events.pop_front();
                }
                events.push_back(Record {
                    source: index,
                    event: extensions::Event {
                        publisher: endpoint.lease.actor.binding().owner.clone(),
                        sequence,
                        payload: payload.into(),
                    },
                });
                worker::encode(&sequence)
            }
            "read" => {
                let after: Option<u64> =
                    serde_json::from_str(payload).map_err(|_| Fault::InvalidPayload)?;
                if let Some(active) = topic.active {
                    let lease = &self.peers[active].endpoint.lease;
                    // No package bytes or worker-supplied status are reflected.
                    return worker::encode(
                        &((after.unwrap_or(0) == 0 && lease.active()).then(|| extensions::Event {
                            publisher: "application".to_string(),
                            sequence: 1,
                            payload: "true".to_string(),
                        })),
                    );
                }
                let visible = |record: &&Record| {
                    let source = &self.peers[record.source].endpoint;
                    source.lease.active() && source.sends_to(endpoint)
                };
                let record = match after {
                    None => events.iter().rev().find(visible),
                    Some(after) => events
                        .iter()
                        .filter(visible)
                        .find(|r| r.event.sequence > after),
                };
                worker::encode(&record.map(|r| &r.event))
            }
            _ => Err(Fault::Denied),
        }
    }
}

/// There is no public constructor from a caller ID, registration name or wire
/// payload. Only the private connection created at launch owns this endpoint.
pub(super) struct Connection {
    registry: Weak<Registry>,
    index: usize,
}

impl Connection {
    fn context(&self, api: &Requirement) -> Answer<(Arc<Registry>, CallChain, Ticket)> {
        api.validate()?;
        let broker = self.registry.upgrade().ok_or(Fault::Unavailable)?;
        let source = &broker.peers[self.index].endpoint;
        source.charge()?;
        let (chain, ticket) = source.current(false)?;
        if api.id == extensions::EVENTS {
            if api.major != extensions::MAJOR || api.min_minor != 0 {
                return Err(Fault::IncompatibleVersion);
            }
        } else {
            // Resolve only imports selected by the dependency plan. An
            // unrelated interface must not disclose its negotiated version.
            if !source.targets.contains(&(api.id.clone(), api.major)) {
                return Err(Fault::Denied);
            }
            let target = &broker.peers[broker.route(api)?.index].endpoint;
            if !source.sends_to(target) || !target.sends_to(source) {
                return Err(Fault::Denied);
            }
        }
        Ok((broker, chain, ticket))
    }
}

impl Services for Connection {
    fn defer(&self, api: &Requirement, method: &str, input: &str) -> Answer<DeferredId> {
        self.retain(api, method, input)
    }

    fn run_deferred(
        &self,
        api: &Requirement,
        method: &str,
        id: DeferredId,
    ) -> ReportedCall<String> {
        self.dispatch_retained(api, method, id)
    }

    fn resolve(&self, api: &Requirement) -> Answer<Descriptor> {
        let (registry, chain, ticket) = self.context(api)?;
        let actor = &registry.peers[self.index].endpoint.lease;
        let mut descriptor = if api.id == extensions::EVENTS {
            Descriptor {
                id: api.id.clone(),
                major: extensions::MAJOR,
                minor: 0,
                client_crate: None,
                operations: actor
                    .actor
                    .grants()
                    .operations()
                    .iter()
                    .filter(|o| o.interface == extensions::EVENTS)
                    .map(|o| o.operation.clone())
                    .collect(),
            }
        } else {
            registry.route(api)?.descriptor.clone()
        };
        descriptor
            .operations
            .retain(|operation| actor.allows(&api.id, api.major, operation));
        if descriptor.operations.is_empty() || !chain.active() || !ticket.active() {
            return Err(Fault::Denied);
        }
        Ok(descriptor)
    }

    fn invoke(&self, api: &Requirement, method: &str, input: &str) -> Answer<String> {
        self.invoke_reported(api, method, input)?.result
    }

    fn invoke_reported(
        &self,
        api: &Requirement,
        method: &str,
        input: &str,
    ) -> ReportedCall<String> {
        api.validate_call(method, input)?;
        let (registry, chain, ticket) = self.context(api)?;
        let entry = op(api, method);
        let actor = chain.actor();
        if chain.check(&actor.binding().scope, &entry, Access::UserOnly)
            != streaming_security::Decision::Granted
        {
            return Err(Fault::Denied);
        }
        let result = if api.id == extensions::EVENTS {
            Completion {
                result: Ok(registry.event(self.index, method, input, &ticket)?),
                decision: Decision::fulfilled(),
            }
        } else {
            if serde_json::from_str::<serde_json::Value>(input).is_err() {
                return Err(Fault::InvalidPayload);
            }
            let route = registry.route(api)?;
            registry
                .submit(route, entry, input, Some(chain.clone()), ticket.clone())?
                .wait()?
        };
        if !registry.peers[self.index]
            .endpoint
            .lease
            .check_exchange(&chain, &ticket)
        {
            return Err(Fault::Denied);
        }
        Ok(result)
    }
}

/// Application control plane. Group membership never grants access to a
/// provider. All calls, including operator entry points, must be selected.
pub struct Group(Arc<Registry>);

impl Group {
    pub(super) fn start(proposal: Proposal) -> Result<Self, Error> {
        let mut registry = Registry {
            peers: Vec::new(),
            routes: BTreeMap::new(),
            members: BTreeMap::new(),
            topics: BTreeMap::new(),
            ports: proposal.message_ports.into_iter().map(Into::into).collect(),
        };
        let mut queues = Vec::new();
        for (index, unit) in proposal.units.iter().enumerate() {
            let endpoint = Arc::new(Endpoint::new(unit, index)?);
            let (process, queue) = Process::prepare();
            queues.push(queue);
            for member in &unit.members {
                registry.members.insert(member.id.clone(), index);
                let descriptor = member.descriptor.clone();
                registry.routes.insert(
                    (descriptor.id.clone(), descriptor.major),
                    Route {
                        index,
                        descriptor,
                        entries: member.entries.clone(),
                    },
                );
            }
            registry.peers.push(Peer { endpoint, process });
        }
        for topic in proposal.topics {
            let verbs = [
                format!("read.{}", topic.name),
                format!("publish.{}", topic.name),
            ];
            let uncleared = registry
                .peers
                .iter()
                .enumerate()
                .filter_map(|(i, peer)| {
                    let endpoint = &peer.endpoint;
                    (!endpoint.data.receive_file_data
                        && verbs.iter().any(|op| {
                            endpoint
                                .lease
                                .actor
                                .allows(extensions::EVENTS, extensions::MAJOR, op)
                        }))
                    .then_some(i)
                })
                .collect();
            registry.topics.insert(
                topic.name,
                Topic {
                    active: topic.active.map(|id| registry.members[&id]),
                    capacity: topic.capacity,
                    schema: topic.schema,
                    uncleared,
                    events: Mutex::default(),
                },
            );
        }
        let group = Self(Arc::new(registry));
        for (index, (unit, queue)) in proposal.units.into_iter().zip(queues).enumerate() {
            let peer = &group.0.peers[index];
            let connection = Connection {
                registry: Arc::downgrade(&group.0),
                index,
            };
            peer.process
                .launch(unit, queue, peer.endpoint.clone(), connection)?;
        }
        Ok(group)
    }

    /// Submit without waiting on a consumer, worker, disk, or the OS
    /// supervisor. Use a dedicated control thread for encoding and dispatch.
    pub fn submit(
        &self,
        api: &Requirement,
        method: &str,
        payload: &str,
        timeout: Duration,
    ) -> Answer<Pending> {
        api.validate_call(method, payload)?;
        if timeout.is_zero() || timeout > MAX_WAIT {
            return Err(Fault::InvalidContract);
        }
        if serde_json::from_str::<serde_json::Value>(payload).is_err() {
            return Err(Fault::InvalidPayload);
        }
        let route = self.0.route(api)?;
        if self.0.dedicated(api) || !route.entries.iter().any(|entry| entry == method) {
            return Err(Fault::Denied);
        }
        self.0.submit(
            route,
            op(api, method),
            payload,
            None,
            Ticket {
                until: Instant::now() + timeout,
                cancelled: Arc::default(),
            },
        )
    }

    /// Queue a versioned call without blocking on the peer. The method fixes
    /// both payload types before submission. Use the returned handle to see
    /// the provider's decision, including a fallback or failed operation.
    /// Serialization and polling belong on the application control thread.
    pub fn submit_method<I: serde::Serialize, O: serde::de::DeserializeOwned>(
        &self,
        method: Method<I, O>,
        input: &I,
        timeout: Duration,
    ) -> Answer<TypedPending<O>> {
        let payload = worker::encode(input)?;
        let pending = self.submit(&method.requirement(), method.operation, &payload, timeout)?;
        Ok(TypedPending(pending, std::marker::PhantomData))
    }

    /// Blocking management call. Never use on input, sound, render or pacing threads.
    pub fn call<I: serde::Serialize, O: serde::de::DeserializeOwned>(
        &self,
        method: Method<I, O>,
        input: &I,
        timeout: Duration,
    ) -> Answer<O> {
        self.submit_method(method, input, timeout)?.wait()?.result
    }

    /// Revokes the entire shared trust unit, if any. Re-inspect the pinned
    /// deployment to change members, grants, or start a new session.
    pub fn revoke(&self, id: &str) -> Answer<()> {
        let index = self.0.members.get(id).ok_or(Fault::MissingProvider)?;
        self.0.peers[*index].endpoint.lease.stop();
        Ok(())
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        for peer in &self.0.peers {
            peer.endpoint.lease.closing.store(true, Ordering::Release);
            peer.process.close();
        }
        let until = Instant::now() + Duration::from_millis(750);
        for peer in &self.0.peers {
            peer.process.retire(until);
        }
    }
}

/// The deadline includes queue wait and every nested exchange. Dropping a
/// pending operation cancels release of results and later broker effects.
/// It cannot undo a previously completed action.
pub struct Pending {
    reply: mpsc::Receiver<ReportedCall<String>>,
    ticket: Ticket,
    lease: Lease,
    consumed: bool,
    max_response: usize,
}

impl Pending {
    fn finish(&mut self, report: ReportedCall<String>) -> ReportedCall<String> {
        self.consumed = true;
        if !self.ticket.active()
            || !self.lease.active()
            || self.lease.closing.load(Ordering::Acquire)
        {
            return Err(Fault::Unavailable);
        }
        if report.as_ref().is_ok_and(|reply| {
            reply
                .result
                .as_ref()
                .is_ok_and(|bytes| bytes.len() > self.max_response)
        }) {
            return Err(Fault::LimitExceeded);
        }
        report
    }
    pub fn try_take(&mut self) -> Option<ReportedCall<String>> {
        if self.consumed {
            return None;
        }
        match self.reply.try_recv() {
            Ok(report) => Some(self.finish(report)),
            Err(mpsc::TryRecvError::Empty) if self.ticket.active() && self.lease.active() => None,
            _ => Some(self.finish(Err(Fault::Unavailable))),
        }
    }
    pub fn wait(mut self) -> ReportedCall<String> {
        if self.consumed {
            return Err(Fault::Denied);
        }
        let report = self
            .reply
            .recv_timeout(self.ticket.until.saturating_duration_since(Instant::now()))
            .unwrap_or(Err(Fault::Unavailable));
        self.finish(report)
    }
    pub fn cancel(self) {}
}
impl Drop for Pending {
    fn drop(&mut self) {
        if !self.consumed {
            self.ticket.cancelled.store(true, Ordering::Release);
        }
    }
}

/// One typed application call with the original deadline and cancellation
/// ticket. A provider error retains its decision. Malformed or mismatched
/// output is a local interface error and must not trigger an automatic retry.
#[must_use = "dropping an outstanding call cancels delivery"]
pub struct TypedPending<O>(Pending, std::marker::PhantomData<fn() -> O>);

impl<O: serde::de::DeserializeOwned> TypedPending<O> {
    fn decode(report: ReportedCall<String>) -> ReportedCall<O> {
        let report = report?;
        let result = match report.result {
            Ok(payload) => Ok(serde_json::from_str(&payload).map_err(|_| Fault::InvalidPayload)?),
            Err(error) => Err(error),
        };
        Ok(Completion {
            result,
            decision: report.decision,
        })
    }

    /// Deliver at most once. Returns None before completion or after delivery.
    pub fn try_take(&mut self) -> Option<ReportedCall<O>> {
        self.0.try_take().map(Self::decode)
    }

    /// Wait only through the remaining deadline, even after polling.
    pub fn wait(self) -> ReportedCall<O> {
        Self::decode(self.0.wait())
    }

    /// Stop delivery and later broker effects, as when dropping the handle.
    pub fn cancel(self) {
        self.0.cancel();
    }
}
