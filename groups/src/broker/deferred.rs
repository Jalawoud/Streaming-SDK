//! One immutable request per receipt. There is no entry point for worker-
//! supplied origins, scopes, targets, deadlines or replacement payloads.
use super::*;
use crate::review::DeferredRule;
use std::num::NonZeroUsize;
use streaming_security::DeferredQueue;

struct Request {
    api: Requirement,
    payload: String,
    ticket: Ticket,
}

pub(super) struct Deferred {
    rules: BTreeSet<DeferredRule>,
    requests: Mutex<DeferredQueue<Request>>,
}

impl Deferred {
    pub fn new(rules: BTreeSet<DeferredRule>) -> Self {
        Self {
            rules,
            requests: Mutex::new(DeferredQueue::new(NonZeroUsize::new(QUEUE).unwrap())),
        }
    }

    fn allows(&self, chain: &CallChain, effect: &Operation) -> bool {
        let [_, receiver] = chain.hops() else {
            return false;
        };
        let Some(entry) = &receiver.entry else {
            return false;
        };
        self.rules
            .iter()
            .any(|rule| rule.from == entry.operation && &rule.effect == effect)
    }
}

impl Connection {
    pub(super) fn retain(
        &self,
        api: &Requirement,
        method: &str,
        input: &str,
    ) -> Answer<DeferredId> {
        api.validate_call(method, input)?;
        if serde_json::from_str::<serde_json::Value>(input).is_err() {
            return Err(Fault::InvalidPayload);
        }
        let (registry, chain, current) = self.context(api)?;
        let actor = &registry.peers[self.index].endpoint;
        let effect = op(api, method);
        if !actor.deferred.allows(&chain, &effect)
            || !registry
                .route(api)?
                .descriptor
                .operations
                .contains(&effect.operation)
        {
            return Err(Fault::Denied);
        }
        let until = Instant::now() + MAX_WAIT;
        let request = Request {
            api: api.clone(),
            payload: input.into(),
            ticket: Ticket {
                until,
                cancelled: current.cancelled,
            },
        };
        let job = chain.defer_user(&chain.actor().binding().scope, &effect, until, request)?;
        let id = DeferredId::new(nonce()?);
        actor
            .deferred
            .requests
            .lock()
            .map_err(|_| Fault::Unavailable)?
            .push(id, job)?;
        Ok(id)
    }

    pub(super) fn dispatch_retained(
        &self,
        api: &Requirement,
        method: &str,
        id: DeferredId,
    ) -> ReportedCall<String> {
        api.validate_call(method, "")?;
        let registry = self.registry.upgrade().ok_or(Fault::Unavailable)?;
        let actor = &registry.peers[self.index].endpoint;
        actor.charge()?;
        // The legacy RunDeferred frame carries no live call ID. It cannot
        // inherit, replace, or return through a different active invocation.
        if !actor.slot.idle() {
            return Err(Fault::Busy);
        }
        let job = actor
            .deferred
            .requests
            .lock()
            .map_err(|_| Fault::Unavailable)?
            .take(id)?;
        let requested = op(api, method);
        let principal = actor.slot.principal();
        job.run(
            principal,
            &principal.binding().scope,
            |chain, effect| {
                *effect == requested
                    && actor.deferred.allows(chain, effect)
                    && actor.lease.refresh()
            },
            |chain, effect, request| {
                if request.api != *api || !request.ticket.active() || !chain.refresh() {
                    return Err(Fault::Denied);
                }
                let route = registry.route(&request.api)?;
                let target = &registry.peers[route.index].endpoint;
                if !actor.targets.contains(&(api.id.clone(), api.major))
                    || !actor.sends_to(target)
                    || !target.sends_to(actor)
                    || !target.lease.refresh()
                {
                    return Err(Fault::Denied);
                }
                registry
                    .submit(
                        route,
                        effect.clone(),
                        &request.payload,
                        Some(chain.clone()),
                        request.ticket,
                    )?
                    .wait()
            },
        )
    }
}
