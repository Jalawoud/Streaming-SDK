//! One deferred queue per authenticated sandbox connection. Never hold the
//! queue lock across policy, dispatch, or refresh callbacks.
use super::*;
use host::interfaces::{DeferredId, ReportedCall, worker::CallId};
use security_sdk::{DeferredQueue, DeferredState};
use std::{
    num::NonZeroUsize,
    time::{Duration, Instant},
};

type Outcome<T> = std::result::Result<T, InterfaceError>;
struct Pinned {
    route: Requirement,
    request: Vec<u8>,
}
pub(super) struct Queue(Mutex<DeferredQueue<Pinned>>);
impl Default for Queue {
    fn default() -> Self {
        Self(Mutex::new(DeferredQueue::new(
            NonZeroUsize::new(32).unwrap(),
        )))
    }
}

pub(super) fn reported(peer: &Peer, method: &str, args: &[u8]) -> ReportedCall<String> {
    let raw = peer
        .invoke(method, args)
        .map_err(|_| InterfaceError::Unavailable)?;
    let reply: ReportedCall<String> =
        serde_json::from_slice(&raw).map_err(|_| InterfaceError::InvalidPayload)?;
    let response = reply?;
    response
        .decision
        .check_result(response.result.is_ok())
        .map_err(|_| InterfaceError::ProviderFailed)?;
    if let Ok(value) = &response.result {
        if value.len() > host::interfaces::MAX_PAYLOAD {
            return Err(InterfaceError::LimitExceeded);
        }
        serde_json::from_str::<Value>(value).map_err(|_| InterfaceError::InvalidPayload)?;
    }
    Ok(response)
}

impl Broker {
    fn effect(&self, r: &Requirement, op: &str) -> Outcome<Operation> {
        r.validate_call(op, "")?;
        if r.id == WORKER_INTERFACE || !self.1.allows(&r.id, r.major, op) {
            return Err(InterfaceError::Denied);
        }
        Ok(Operation {
            interface: r.id.clone(),
            major: r.major,
            operation: op.into(),
        })
    }
    pub(super) fn submit(&self, r: &Requirement, op: &str, payload: &str) -> Outcome<DeferredId> {
        r.validate_call(op, payload)?;
        serde_json::from_str::<Value>(payload).map_err(|_| InterfaceError::InvalidPayload)?;
        let slot = self.2.as_ref().ok_or(InterfaceError::Denied)?;
        let chain = slot.resolve(CallId::current())?;
        let effect = self.effect(r, op)?;
        let b = self.1.binding();
        let origin = chain.origin().binding();
        let args=json(json!({"origin":origin.owner,"origin_scope":origin.scope,"origin_revision":origin.revision,
            "entry":chain.hops().get(1).and_then(|h|h.entry.as_ref()),"receiver":b.owner,"scope":b.scope,"revision":b.revision,
            "interface":r,"operation":op,"payload":payload})).map_err(|_|InterfaceError::InvalidPayload)?;
        // Only the trusted host chooses a lifetime (null = deny).
        let reply = self
            .0
            .invoke("security.worker.defer_approve", &args)
            .map_err(|_| InterfaceError::Denied)?;
        let millis: Option<u64> = parse(&reply).map_err(|_| InterfaceError::Denied)?;
        let expires = Instant::now()
            .checked_add(Duration::from_millis(millis.ok_or(InterfaceError::Denied)?))
            .ok_or(InterfaceError::Denied)?;
        let job = chain.defer(
            &b.scope,
            &effect,
            expires,
            Pinned {
                route: r.clone(),
                request: args,
            },
        )?;
        let mut key = [0; 16];
        getrandom::fill(&mut key).map_err(|_| InterfaceError::Unavailable)?;
        let id = DeferredId::new(key);
        self.3
            .0
            .lock()
            .map_err(|_| InterfaceError::Unavailable)?
            .push(id, job)?;
        Ok(id)
    }
    pub(super) fn execute(
        &self,
        r: &Requirement,
        op: &str,
        id: DeferredId,
    ) -> ReportedCall<String> {
        let slot = self.2.as_ref().ok_or(InterfaceError::Denied)?;
        if !slot.idle() || CallId::current().is_some() {
            return Err(InterfaceError::Busy);
        }
        let effect = self.effect(r, op)?;
        let job = self
            .3
            .0
            .lock()
            .map_err(|_| InterfaceError::Unavailable)?
            .take(id)?;
        if job.effect() != &effect || job.state() != DeferredState::Ready {
            return Err(InterfaceError::Denied);
        }
        job.run(
            slot.principal(),
            &self.1.binding().scope,
            |_, saved| saved == &effect,
            |chain, _, pinned| {
                if pinned.route != *r || !chain.is_deferred() {
                    return Err(InterfaceError::Denied);
                }
                let approved = self
                    .0
                    .invoke("security.worker.defer_recheck", &pinned.request)
                    .and_then(|v| parse::<bool>(&v))
                    .unwrap_or(false);
                if !approved || !chain.refresh() {
                    return Err(InterfaceError::Denied);
                }
                reported(&self.0, "security.worker.defer_dispatch", &pinned.request)
            },
        )
    }
}

#[test]
fn private_receipt_requires_exact_completed_receiver() {
    use security_sdk::{CallChain, CallSlot, Principal};
    let entry: Operation = serde_json::from_value(crate::security::tests::read()).unwrap();
    let effect: Operation = serde_json::from_value(crate::security::tests::write()).unwrap();
    let mut p = Policy::default();
    p.register(effect.clone(), Access::Admin).unwrap();
    let origin = Mediator::callbacks("caller", [entry.clone()]).unwrap();
    let receiver = p
        .activate(
            Binding {
                owner: "provider".into(),
                scope: "seat".into(),
                revision: 1,
            },
            &Request {
                level: security_sdk::Level::Admin,
                required: vec![effect.clone()],
                optional: vec![],
            },
            vec![effect.clone()],
        )
        .unwrap();
    let slot = Arc::new(CallSlot::new(Principal::reviewed(&receiver)));
    let b = Broker(
        Peer::new(|method, bytes| {
            let args: Value = parse(bytes)?;
            assert_eq!(args["origin"], "caller");
            assert_eq!(args["payload"], "123");
            match method {
                "security.worker.defer_approve" => json(5000),
                "security.worker.defer_recheck" => json(true),
                "security.worker.defer_dispatch" => {
                    json(ReportedCall::<String>::Ok(host::outcome::Completion {
                        result: Ok("42".into()),
                        decision: host::outcome::Decision::fulfilled(),
                    }))
                }
                _ => panic!("unexpected peer request"),
            }
        }),
        receiver,
        Some(slot.clone()),
        Queue::default(),
    );
    let chain = CallChain::start(Principal::reviewed(&origin));
    let call = chain.enter(&entry, slot.principal().clone(), None).unwrap();
    let key = CallId::new([1; 16]);
    let binding = slot.bind(key, call).unwrap();
    let r = Requirement::new(&effect.interface, effect.major, 0);
    assert!(b.defer(&r, &effect.operation, "123").is_err());
    let id = key.run(|| b.defer(&r, &effect.operation, "123")).unwrap();
    assert_eq!(
        b.run_deferred(&r, &effect.operation, id).unwrap_err(),
        InterfaceError::Busy
    );
    binding.complete();
    assert_eq!(
        b.run_deferred(&r, &effect.operation, id)
            .unwrap()
            .result
            .unwrap(),
        "42"
    );
    assert!(b.run_deferred(&r, &effect.operation, id).is_err());
}
