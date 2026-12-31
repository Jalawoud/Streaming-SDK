//! Host-owned composition of ordinary granted operations. Workers cannot
//! choose another caller, supply a participant list or forge an event source.
use super::{Access, Grant, Routes, SessionInterfaces};
use crate::Error;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Mutex,
    time::{Duration, Instant},
};
use streaming_host_sdk::{
    interfaces::{
        Descriptor, InterfaceError, Method, ReportedCall, Requirement, Services, catalog,
        extensions::{self, Answer, EVENTS, Event, HOOKS, MAJOR, Mode, Run},
        worker::encode,
    },
    outcome::{Completion, Decision, Disposition},
    session::{CURRENT, StreamInfo},
};

use streaming_security::session::{Play, Subject};

#[derive(Clone, Copy)]
pub(super) struct BoundPlay<'a> {
    pub(super) play: Play<'a>,
    pcm_stage: Option<&'a Grant>,
    live: Option<&'a std::sync::atomic::AtomicBool>,
    authorized: Option<&'a (dyn Fn() -> bool + Sync)>,
}

impl BoundPlay<'_> {
    pub(super) fn active(self) -> bool {
        self.authorized.is_none_or(|check| check())
            && self
                .live
                .is_none_or(|gate| gate.load(std::sync::atomic::Ordering::Acquire))
    }
}

mod plans;
pub use plans::PlanLease;
pub(crate) use plans::ProcessingScope;

/// Names a participant in an operator-defined hook. The caller must also
/// have an independent grant for this exact operation.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Participant {
    pub interface: String,
    pub major: u16,
    #[serde(default)]
    pub min_minor: u16,
    pub operation: String,
}

impl Participant {
    pub fn method<I, O>(method: Method<I, O>) -> Self {
        Self {
            interface: method.interface.into(),
            major: method.major,
            min_minor: method.min_minor,
            operation: method.operation.into(),
        }
    }

    fn matches(&self, stage: &Grant) -> bool {
        self.major == stage.major
            && self.interface == stage.interface
            && self.operation == stage.operation
    }

    fn requirement(&self) -> Requirement {
        Requirement::new(&self.interface, self.major, self.min_minor)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HookConfig {
    pub name: String,
    pub participants: Vec<Participant>,
    pub timeout_ms: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TopicConfig {
    pub name: String,
    pub capacity: usize,
}

#[derive(Default)]
pub(super) struct Extensions {
    pub(super) processing: ProcessingScope,
    pub(super) monitor: Option<super::SessionMonitor>,
    hooks: BTreeMap<String, HookConfig>,
    topics: BTreeMap<String, Topic>,
}

struct Topic {
    capacity: usize,
    log: Mutex<EventLog>,
}

#[derive(Default)]
struct EventLog {
    sequence: u64,
    events: VecDeque<Record>,
    rates: BTreeMap<String, Window>,
}

struct Record {
    event: Event<String>,
    // Approved publishers cannot leave a readable mailbox behind after
    // revocation or retirement. Built-ins and legacy callers live with this graph.
    publisher: Option<streaming_security::Lease>,
}

struct Window {
    start: Instant,
    reads: u16,
    writes: u16,
}

impl EventLog {
    // Keep publication and polling budgets independent, including across
    // publishers. Names are authenticated channel bindings, never JSON IDs.
    fn admit(&mut self, owner: &str, publish: bool, now: Instant) -> Result<(), InterfaceError> {
        const LIMIT: usize = 256;
        const WINDOW: Duration = Duration::from_secs(1);
        let fresh = || Window {
            start: now,
            reads: 0,
            writes: 0,
        };
        if self.rates.len() >= LIMIT && !self.rates.contains_key(owner) {
            self.rates
                .retain(|_, window| now.duration_since(window.start) < WINDOW);
            if self.rates.len() >= LIMIT {
                return Err(InterfaceError::LimitExceeded);
            }
        }
        let window = self.rates.entry(owner.into()).or_insert_with(fresh);
        if now.duration_since(window.start) >= WINDOW {
            *window = fresh();
        }
        let (counter, limit) = if publish {
            (&mut window.writes, 120)
        } else {
            (&mut window.reads, 512)
        };
        if *counter >= limit {
            return Err(InterfaceError::LimitExceeded);
        }
        *counter += 1;
        Ok(())
    }

    fn prune(&mut self) {
        self.events
            .retain(|record| record.publisher.as_ref().is_none_or(|gate| gate.active()));
    }
}

pub(super) fn reserved(id: &str, major: u16) -> bool {
    (matches!(id, HOOKS | EVENTS) && major == MAJOR)
        || (id == CURRENT.interface && major == CURRENT.major)
        || (id == catalog::LIST.interface && major == catalog::LIST.major)
}

impl SessionInterfaces {
    /// Declare a best-effort broadcast or chain over existing signed operations.
    /// All contributions share one deadline. Each invocation enters its normal
    /// layer stack with the original authenticated identity.
    pub fn register_hook(&mut self, hook: HookConfig) -> Result<(), Error> {
        let extensions = &mut self.configuring()?.extensions;
        let hooks = &mut extensions.hooks;
        Requirement::new(HOOKS, MAJOR, 0).validate_call(&hook.name, "")?;
        if hooks.len() >= 64
            || hooks.contains_key(&hook.name)
            || !(1..=extensions::MAX_PARTICIPANTS).contains(&hook.participants.len())
            || !(1..=5000).contains(&hook.timeout_ms)
        {
            return Err("Invalid, duplicate or excessive hook declaration".into());
        }
        extensions.processing.check_exclusive(&hook)?;
        let mut seen = BTreeSet::new();
        for participant in &hook.participants {
            participant
                .requirement()
                .validate_call(&participant.operation, "")?;
            if participant
                .operation
                .starts_with(streaming_host_sdk::settings::peer::PREFIX)
                || super::display::reserved(&participant.interface)
                || reserved(&participant.interface, participant.major)
                || !seen.insert((
                    &participant.interface,
                    participant.major,
                    &participant.operation,
                ))
            {
                return Err("A hook requires distinct ordinary provider operations".into());
            }
        }
        hooks.insert(hook.name.clone(), hook);
        Ok(())
    }

    /// Retain a bounded number of events for this session only.
    pub fn register_topic(&mut self, topic: TopicConfig) -> Result<(), Error> {
        let topics = &mut self.configuring()?.extensions.topics;
        Requirement::new(&topic.name, MAJOR, 0).validate()?;
        Requirement::new(EVENTS, MAJOR, 0).validate_call(&format!("publish.{}", topic.name), "")?;
        if topics.len() >= 32
            || topics.contains_key(&topic.name)
            || !(1..=64).contains(&topic.capacity)
        {
            return Err("Invalid, duplicate or excessive event topic declaration".into());
        }
        topics.insert(
            topic.name,
            Topic {
                capacity: topic.capacity,
                log: Mutex::default(),
            },
        );
        Ok(())
    }

    /// Build the exact grants for a hook selected by the trusted host. This
    /// does not grant any of these operations to the participating workers.
    pub fn hook_grants(&self, name: &str) -> Option<Vec<Grant>> {
        let hook = self.routes.extensions.hooks.get(name)?;
        let mut grants = vec![Grant {
            interface: HOOKS.into(),
            major: MAJOR,
            operation: name.into(),
        }];
        grants.extend(hook.participants.iter().map(|p| Grant {
            interface: p.interface.clone(),
            major: p.major,
            operation: p.operation.clone(),
        }));
        Some(grants)
    }

    /// Bind a trusted built-in caller to ordinary scoped service grants.
    /// The prefix distinguishes host callers from publisher identities.
    pub fn builtin<'a>(
        &'a self,
        id: &str,
        grants: &'a [Grant],
    ) -> Result<impl Services + 'a, Error> {
        self.scoped_builtin(id, grants, None)
    }

    /// A bounded top-level call from a request handler. Concurrent calls to
    /// one provider wait for its slot before entering any layer. The wait,
    /// participants and provider share a deadline. Nested calls still fail
    /// immediately on contention. No call is replayed after submission.
    pub fn builtin_until<'a>(
        &'a self,
        id: &str,
        grants: &'a [Grant],
        deadline: Instant,
    ) -> Result<impl Services + 'a, Error> {
        self.scoped_builtin(id, grants, Some(deadline))
    }

    /// Bind signed session plan dispatch to the host's immutable PLAY.
    /// The identity stays here. Workers see only ordinary stream metadata.
    pub fn builtin_for_play<'a>(
        &'a self,
        grants: &'a [Grant],
        stream: &'a StreamInfo,
        subject: &'a Subject,
        deadline: Instant,
    ) -> Result<impl Services + 'a, Error> {
        let mut host = self.scoped_builtin("moonlight", grants, Some(deadline))?;
        host.play = Some(BoundPlay {
            play: Play { stream, subject },
            pcm_stage: None,
            live: None,
            authorized: None,
        });
        Ok(host)
    }

    /// A queued contribution must be discarded if PLAY ends while waiting
    /// for the provider. The host owns this generation gate, never the worker.
    pub fn builtin_for_live_play<'a>(
        &'a self,
        grants: &'a [Grant],
        stream: &'a StreamInfo,
        subject: &'a Subject,
        live: &'a std::sync::atomic::AtomicBool,
        deadline: Instant,
    ) -> Result<impl Services + 'a, Error> {
        let mut host = self.scoped_builtin("moonlight", grants, Some(deadline))?;
        host.play = Some(BoundPlay {
            play: Play { stream, subject },
            pcm_stage: None,
            live: Some(live),
            authorized: None,
        });
        Ok(host)
    }

    /// Host-only callback for sensitive reports. Recheck the connection and
    /// device after waiting for the endpoint, before handing over any samples.
    pub fn builtin_for_observation<'a>(
        &'a self,
        grants: &'a [Grant],
        stream: &'a StreamInfo,
        subject: &'a Subject,
        live: &'a std::sync::atomic::AtomicBool,
        authorized: &'a (dyn Fn() -> bool + Sync),
        deadline: Instant,
    ) -> Result<impl Services + 'a, Error> {
        let mut host = self.scoped_builtin("moonlight", grants, Some(deadline))?;
        host.play = Some(BoundPlay {
            play: Play { stream, subject },
            pcm_stage: None,
            live: Some(live),
            authorized: Some(authorized),
        });
        Ok(host)
    }

    /// Select one ordered filter without narrowing or manufacturing grants.
    /// The broker still checks the complete declared hook on every fragment.
    pub fn builtin_for_pcm_stage<'a>(
        &'a self,
        grants: &'a [Grant],
        stage: &'a Grant,
        play: Play<'a>,
        live: &'a std::sync::atomic::AtomicBool,
        authorized: &'a (dyn Fn() -> bool + Sync),
        deadline: Instant,
    ) -> Result<impl Services + 'a, Error> {
        let mut host = self.scoped_builtin("moonlight", grants, Some(deadline))?;
        host.play = Some(BoundPlay {
            play,
            pcm_stage: Some(stage),
            live: Some(live),
            authorized: Some(authorized),
        });
        Ok(host)
    }

    fn scoped_builtin<'a>(
        &'a self,
        id: &str,
        grants: &'a [Grant],
        request_deadline: Option<Instant>,
    ) -> Result<Builtin<'a>, Error> {
        crate::module::validate_id(id)?;
        super::access::validate(grants)?;
        self.activate();
        Ok(Builtin {
            play: None,
            request_deadline,
            routes: &self.routes,
            caller: format!("builtin:{id}"),
            grants,
        })
    }
}

struct Builtin<'a> {
    play: Option<BoundPlay<'a>>,
    request_deadline: Option<Instant>,
    routes: &'a Routes,
    caller: String,
    grants: &'a [Grant],
}

impl Builtin<'_> {
    fn access(&self) -> Access<'_> {
        Access {
            play: self.play,
            chain: super::CallChain::start(super::authority::principal(
                &self.caller,
                self.grants,
                None,
            )),
            activation: None,
            display: None,
            request_deadline: self.request_deadline,
            routes: self.routes,
            caller: &self.caller,
            grants: self.grants,
        }
    }
}

impl Services for Builtin<'_> {
    fn resolve(&self, interface: &Requirement) -> Result<Descriptor, InterfaceError> {
        self.access().resolve(interface)
    }
    fn invoke(
        &self,
        interface: &Requirement,
        operation: &str,
        payload: &str,
    ) -> Result<String, InterfaceError> {
        self.access().invoke(interface, operation, payload)
    }
    fn invoke_reported(
        &self,
        interface: &Requirement,
        operation: &str,
        payload: &str,
    ) -> ReportedCall<String> {
        self.access().invoke_reported(interface, operation, payload)
    }
}

impl Access<'_> {
    fn authorize_participants(&self, hook: &HookConfig) -> bool {
        hook.participants
            .iter()
            .all(|p| self.allowed(&p.requirement(), Some(&p.operation)))
    }

    pub(super) fn resolve_extension(
        &self,
        interface: &Requirement,
    ) -> Result<Descriptor, InterfaceError> {
        interface.validate()?;
        if !self.allowed(interface, None) {
            return Err(InterfaceError::Denied);
        }
        if interface.min_minor > 0 {
            return Err(InterfaceError::IncompatibleVersion);
        }
        let ext = &self.routes.extensions;
        let operations: Vec<String> = if interface.id == catalog::LIST.interface {
            if !self.allowed(interface, Some(catalog::LIST.operation)) {
                return Err(InterfaceError::Denied);
            }
            vec![catalog::LIST.operation.into()]
        } else if interface.id == CURRENT.interface {
            if ext.monitor.is_none() {
                return Err(InterfaceError::MissingProvider);
            }
            if !self.allowed(interface, Some(CURRENT.operation)) {
                return Err(InterfaceError::Denied);
            }
            vec![CURRENT.operation.into()]
        } else if interface.id == HOOKS {
            ext.hooks
                .values()
                .filter(|hook| {
                    self.allowed(interface, Some(&hook.name)) && self.authorize_participants(hook)
                })
                .map(|hook| hook.name.clone())
                .collect()
        } else {
            ext.topics
                .keys()
                .flat_map(|topic| [format!("read.{topic}"), format!("publish.{topic}")])
                .filter(|op| self.allowed(interface, Some(op)))
                .collect()
        };
        if operations.is_empty() {
            return Err(InterfaceError::Unavailable);
        }
        Ok(Descriptor {
            id: interface.id.clone(),
            major: MAJOR,
            minor: 0,
            client_crate: Some("streaming-host-sdk".into()),
            operations,
        })
    }

    pub(super) fn extend(
        &self,
        interface: &Requirement,
        operation: &str,
        payload: &str,
    ) -> ReportedCall<String> {
        if !self.allowed(interface, Some(operation)) {
            return Err(InterfaceError::Denied);
        }
        if interface.min_minor > 0 {
            return Err(InterfaceError::IncompatibleVersion);
        }
        let ext = &self.routes.extensions;
        let result = match interface.id.as_str() {
            id if id == catalog::LIST.interface => {
                if operation != catalog::LIST.operation {
                    return Err(InterfaceError::UnknownOperation);
                }
                let after: Option<catalog::Position> =
                    serde_json::from_str(payload).map_err(|_| InterfaceError::InvalidPayload)?;
                let names = self
                    .grants
                    .iter()
                    .map(|grant| (grant.interface.as_str(), grant.major))
                    .collect::<BTreeSet<_>>();
                let visible = names
                    .into_iter()
                    .filter(|key| {
                        after
                            .as_ref()
                            .is_none_or(|(id, major)| *key > (id.as_str(), *major))
                    })
                    .filter_map(|(id, major)| self.resolve(&Requirement::new(id, major, 0)).ok())
                    .filter(|descriptor| !descriptor.operations.is_empty())
                    .take(catalog::PAGE_SIZE)
                    .collect::<Vec<_>>();
                encode(&visible)?
            }
            id if id == CURRENT.interface => {
                let monitor = ext
                    .monitor
                    .as_ref()
                    .ok_or(InterfaceError::MissingProvider)?;
                if operation != CURRENT.operation {
                    return Err(InterfaceError::UnknownOperation);
                }
                serde_json::from_str::<()>(payload).map_err(|_| InterfaceError::InvalidPayload)?;
                encode(&monitor.snapshot())?
            }
            HOOKS => {
                let hook = ext
                    .hooks
                    .get(operation)
                    .ok_or(InterfaceError::UnknownOperation)?;
                // Never partially enter a hook under an incomplete grant set.
                if !self.authorize_participants(hook) {
                    return Err(InterfaceError::Denied);
                }
                // Reject ambiguous fan-out. Each stage receives only the previous
                // stage's complete accepted packet and has its own live lease.
                let stage = self.play.and_then(|p| p.pcm_stage);
                if hook.plan_channel() == Some("pcm_filter") {
                    if !stage.is_some_and(|s| hook.participants.iter().any(|p| p.matches(s))) {
                        return Err(InterfaceError::Denied);
                    }
                } else if stage.is_some() {
                    return Err(InterfaceError::Denied);
                }
                let run: Run =
                    serde_json::from_str(payload).map_err(|_| InterfaceError::InvalidPayload)?;
                validate_json(&run.payload, extensions::MAX_CONTRIBUTION)?;
                let replies = self.contributions(hook, run);
                if !self.allowed(interface, Some(operation)) || !self.authorize_participants(hook) {
                    return Err(InterfaceError::Denied);
                }
                encode(&replies)?
            }
            EVENTS => {
                let (action, name) = operation
                    .split_once('.')
                    .ok_or(InterfaceError::UnknownOperation)?;
                let topic = ext
                    .topics
                    .get(name)
                    .ok_or(InterfaceError::UnknownOperation)?;
                let result = topic.call(self, action, operation, payload)?;
                if !self.allowed(interface, Some(operation)) {
                    return Err(InterfaceError::Denied);
                }
                result
            }
            _ => return Err(InterfaceError::MissingProvider),
        };
        // Fulfillment here means the broker returned the report. Each
        // participant's decision remains attached to its own answer.
        Ok(Completion {
            result: Ok(result),
            decision: Decision::fulfilled(),
        })
    }

    fn contributions(&self, hook: &HookConfig, mut run: Run) -> Vec<Answer<String>> {
        let deadline = Instant::now() + Duration::from_millis(hook.timeout_ms.into());
        let mut answers = Vec::with_capacity(hook.participants.len());
        let channel = hook.plan_channel();
        let permitted = channel.is_none_or(|operation| {
            self.caller == streaming_host_sdk::session::worker::MOONLIGHT
                && self.play.is_none_or(BoundPlay::active)
                && (!matches!(operation, "encoder_observe" | "capture_observe")
                    || self.play.is_some_and(|p| p.live.is_some()))
                && (operation != "gamepad_filter" || self.play.is_some_and(|p| p.live.is_some()))
                && (!matches!(
                    operation,
                    "pcm_observe" | "pcm_filter" | "gamepad_observe" | "haptics_observe"
                ) || self
                    .play
                    .is_some_and(|p| p.authorized.is_some() && p.live.is_some()))
                && self.routes.extensions.processing.permits(
                    operation,
                    &run,
                    self.play.map(|p| p.play),
                )
        });
        let mut path = self.chain.clone();
        for target in &hook.participants {
            if self
                .play
                .and_then(|p| p.pcm_stage)
                .is_some_and(|s| !target.matches(s))
            {
                continue;
            }
            let reply = if !permitted {
                Err(InterfaceError::Denied)
            } else {
                Access {
                    chain: path.clone(),
                    ..*self
                }
                .invoke_by(
                    &target.requirement(),
                    &target.operation,
                    &run.payload,
                    deadline,
                    channel,
                    Some(&hook.name),
                )
            }
            .map(|mut completion| {
                if let Ok(value) = &completion.result {
                    if let Err(error) = validate_json(value, extensions::MAX_CONTRIBUTION) {
                        // Preserve the original explanation and its audit ID.
                        completion.result = Err(error);
                        return completion;
                    }
                    // A provider can encode a domain failure as a successful
                    // transport reply. Never pass it on as a transformation.
                    if run.mode == Mode::Chain
                        && completion.decision.disposition()
                            != Disposition::Changed(
                                streaming_host_sdk::logging::FailureAction::FailOperation,
                            )
                    {
                        let entry = Grant {
                            interface: target.interface.clone(),
                            major: target.major,
                            operation: target.operation.clone(),
                        };
                        let sources = self
                            .provider(&target.requirement(), Some(&target.operation))
                            .and_then(|p| p.contributed(&path, &entry));
                        match sources {
                            Ok(updated) => {
                                path = updated;
                                run.payload.clone_from(value);
                            }
                            Err(error) => completion.result = Err(error),
                        }
                    }
                }
                completion
            });
            answers.push(Answer {
                interface: target.interface.clone(),
                major: target.major,
                operation: target.operation.clone(),
                reply,
            });
        }
        answers
    }
}

fn validate_json(payload: &str, limit: usize) -> Result<(), InterfaceError> {
    if payload.len() > limit {
        return Err(InterfaceError::LimitExceeded);
    }
    serde_json::from_str::<serde_json::Value>(payload)
        .map_err(|_| InterfaceError::InvalidPayload)?;
    Ok(())
}

impl Topic {
    fn call(
        &self,
        access: &Access<'_>,
        action: &str,
        operation: &str,
        payload: &str,
    ) -> Result<String, InterfaceError> {
        let caller = access.caller;
        let mut log = self.log.lock().map_err(|_| InterfaceError::Unavailable)?;
        let now = Instant::now();
        if access
            .request_deadline
            .is_some_and(|deadline| now >= deadline)
            || !access.chain.active()
        {
            return Err(InterfaceError::Denied);
        }
        log.admit(caller, action == "publish", now)?;
        log.prune();
        match action {
            "publish" => {
                validate_json(payload, extensions::MAX_EVENT)?;
                let publisher = match access.activation {
                    Some(approval) => {
                        let mediator = approval.mediator();
                        Some(
                            mediator
                                .lease(&mediator.binding().scope, EVENTS, MAJOR, operation)
                                .ok_or(InterfaceError::Denied)?,
                        )
                    }
                    None => None,
                };
                // Keep the high-water mark even when every source was retired.
                let sequence = log
                    .sequence
                    .checked_add(1)
                    .ok_or(InterfaceError::LimitExceeded)?;
                if log.events.len() == self.capacity {
                    log.events.pop_front();
                }
                log.sequence = sequence;
                log.events.push_back(Record {
                    publisher,
                    event: Event {
                        publisher: caller.into(),
                        sequence,
                        payload: payload.into(),
                    },
                });
                encode(&sequence)
            }
            "read" => {
                let after: Option<u64> =
                    serde_json::from_str(payload).map_err(|_| InterfaceError::InvalidPayload)?;
                let record = match after {
                    Some(sequence) => log.events.iter().find(|r| r.event.sequence > sequence),
                    None => log.events.back(),
                };
                let result = encode(&record.map(|r| &r.event))?;
                if record
                    .and_then(|r| r.publisher.as_ref())
                    .is_some_and(|gate| !gate.active())
                {
                    return Err(InterfaceError::Denied);
                }
                Ok(result)
            }
            _ => Err(InterfaceError::UnknownOperation),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interfaces::WorkerAccount;
    use extensions::{Cursor, Hook, Topic};

    const METER: Topic<u64> = Topic::new("demo.meter");
    const TRANSFORM: Hook<u64, u64> = Hook::new("demo.transform.v1");
    const STEP: Method<u64, u64> = TRANSFORM.method("demo.step", 1, 0, "step");

    fn registry() -> SessionInterfaces {
        // No process is launched by these broker-only tests.
        SessionInterfaces::new(WorkerAccount::for_test()).unwrap()
    }

    fn meter(capacity: usize) -> TopicConfig {
        TopicConfig {
            name: METER.name().into(),
            capacity,
        }
    }

    #[test]
    fn topic_rate_limits_are_per_verified_sender_and_direction_and_recover() {
        let mut log = EventLog::default();
        let now = Instant::now();
        for _ in 0..120 {
            log.admit("writer", true, now).unwrap();
        }
        assert_eq!(
            log.admit("writer", true, now),
            Err(InterfaceError::LimitExceeded)
        );
        log.admit("peer", true, now).unwrap();
        for _ in 0..512 {
            log.admit("writer", false, now).unwrap();
        }
        assert_eq!(
            log.admit("writer", false, now),
            Err(InterfaceError::LimitExceeded)
        );
        for n in 2..256 {
            log.admit(&format!("peer-{n}"), true, now).unwrap();
        }
        assert_eq!(
            log.admit("extra", true, now),
            Err(InterfaceError::LimitExceeded)
        );
        let later = now + Duration::from_secs(1);
        log.admit("extra", true, later).unwrap();
        log.admit("writer", true, later).unwrap();
        log.admit("writer", false, later).unwrap();
    }

    #[test]
    fn topics_isolate_graphs_validate_before_publish_and_recover_after_wrong_schema() {
        let mut first = registry();
        let mut second = registry();
        first.register_topic(meter(2)).unwrap();
        second.register_topic(meter(2)).unwrap();
        let publish = [Grant::publish(&METER)];
        let read = [Grant::read(&METER)];
        let writer = first.builtin("writer", &publish).unwrap();
        let reader = first.builtin("reader", &read).unwrap();
        let other = second.builtin("reader", &read).unwrap();
        let route = Requirement::new(EVENTS, MAJOR, 0);
        let op = &publish[0].operation;
        assert_eq!(
            reader.resolve(&route).unwrap().operations,
            ["read.demo.meter"]
        );
        assert!(matches!(METER.latest(&writer), Err(InterfaceError::Denied)));
        assert_eq!(METER.publish(&reader, &1), Err(InterfaceError::Denied));
        assert_eq!(
            writer.invoke(&route, op, "{"),
            Err(InterfaceError::InvalidPayload)
        );
        assert_eq!(
            writer.invoke(&route, op, &"0".repeat(extensions::MAX_EVENT + 1)),
            Err(InterfaceError::LimitExceeded)
        );
        assert_eq!(
            writer.invoke(&Requirement::new(EVENTS, MAJOR, 1), op, "1"),
            Err(InterfaceError::IncompatibleVersion)
        );
        assert!(METER.latest(&reader).unwrap().is_none());
        assert_eq!(METER.publish(&writer, &4).unwrap(), 1);
        let mut cursor = Cursor::default();
        let sample = METER.next(&reader, &mut cursor).unwrap().unwrap();
        assert_eq!(sample.event.publisher, "builtin:writer");
        assert_eq!(sample.event.payload, 4);
        assert_eq!(sample.missed, 0);
        assert!(METER.latest(&other).unwrap().is_none());
        assert_eq!(writer.invoke(&route, op, "false").unwrap(), "2");
        assert_eq!(METER.publish(&writer, &6).unwrap(), 3);
        assert!(matches!(
            METER.next(&reader, &mut cursor),
            Err(InterfaceError::InvalidPayload)
        ));
        assert_eq!(cursor.sequence(), 2);
        assert_eq!(
            METER
                .next(&reader, &mut cursor)
                .unwrap()
                .unwrap()
                .event
                .payload,
            6
        );
        assert!(METER.next(&reader, &mut cursor).unwrap().is_none());
        assert_eq!(METER.publish(&writer, &7).unwrap(), 4);
        assert_eq!(
            METER
                .next(&reader, &mut Cursor::default())
                .unwrap()
                .unwrap()
                .missed,
            2
        );
        assert_eq!(METER.latest(&reader).unwrap().unwrap().payload, 7);
    }

    #[test]
    fn reject_invalid_compositions_before_publication_and_preserve_independent_results() {
        let mut session = registry();
        assert!(session.register_topic(meter(0)).is_err());
        assert!(session.register_topic(meter(65)).is_err());
        session.register_topic(meter(64)).unwrap();
        assert!(session.register_topic(meter(1)).is_err());
        let hook = |timeout_ms, participants| HookConfig {
            name: TRANSFORM.name().into(),
            timeout_ms,
            participants,
        };
        let step = || Participant::method(STEP);
        for invalid in [
            hook(1, vec![]),
            hook(0, vec![step()]),
            hook(5001, vec![step()]),
            hook(50, vec![step(), step()]),
            hook(
                50,
                (0..=extensions::MAX_PARTICIPANTS)
                    .map(|i| Participant {
                        operation: format!("step{i}"),
                        ..step()
                    })
                    .collect(),
            ),
            hook(
                50,
                vec![Participant {
                    operation: "streaming.settings.set.source".into(),
                    ..step()
                }],
            ),
            hook(50, vec![Participant::method(CURRENT)]),
            hook(50, vec![Participant::method(catalog::LIST)]),
            hook(
                50,
                vec![Participant {
                    interface: HOOKS.into(),
                    ..step()
                }],
            ),
            hook(
                50,
                vec![Participant {
                    interface: EVENTS.into(),
                    ..step()
                }],
            ),
        ] {
            assert!(session.register_hook(invalid).is_err());
        }
        session.register_hook(hook(100, vec![step()])).unwrap();
        assert!(session.register_hook(hook(100, vec![step()])).is_err());
        let grants = session.hook_grants(TRANSFORM.name()).unwrap();
        let restricted = session.builtin("restricted", &grants[..1]).unwrap();
        assert!(matches!(
            TRANSFORM.broadcast(&restricted, &1),
            Err(InterfaceError::Denied)
        ));
        let allowed = session.builtin("allowed", &grants).unwrap();
        let route = Requirement::new(HOOKS, MAJOR, 0);
        for (payload, error) in [
            ("invalid".into(), InterfaceError::InvalidPayload),
            (
                "1".repeat(extensions::MAX_CONTRIBUTION + 1),
                InterfaceError::LimitExceeded,
            ),
        ] {
            let run = encode(&Run {
                mode: Mode::Chain,
                payload,
            })
            .unwrap();
            assert_eq!(allowed.invoke(&route, TRANSFORM.name(), &run), Err(error));
        }
        // This grant permits dispatch but cannot manufacture a provider.
        let answers = TRANSFORM.broadcast(&allowed, &1).unwrap();
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0].reply, Err(InterfaceError::MissingProvider));
    }
}
