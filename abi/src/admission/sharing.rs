//! A clone of the host's session authority keeps the original callback and
//! journal. It cannot replace the target, grant plugins access or register a
//! new policy. All clones settle the same SDK gate.
use super::*;
use std::cell::Cell;

thread_local! {
    static IN_RECORDER: Cell<bool> = const {Cell::new(false)};
}

// The SDK invokes its recorder under a target lock. Refuse reentry through
// a different clone on this thread rather than waiting for our own callback.
pub(super) fn notify(peer: &Peer, method: &str, value: Value) -> Result<Vec<u8>> {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            IN_RECORDER.set(self.0);
        }
    }
    let _reset = Reset(IN_RECORDER.replace(true));
    peer.invoke(method, &json(value)?)
}

pub(super) fn ensure_idle() -> Result<()> {
    if IN_RECORDER.get() {
        return Err(Error {
            code: 4,
            message: "cannot decide from an admission recorder".into(),
        });
    }
    Ok(())
}

pub(super) struct Session {
    pub(super) gate: Arc<services::SharedSession>,
    pub(super) state: Arc<grants::State>,
    pub(super) origin: Origin,
    pub(super) journal: Arc<Journal>,
    pub(super) enforced: Arc<Mutex<Option<(Enforcement, bool)>>>,
}

pub(super) fn session_call(
    gate: &services::SharedSession,
    state: &grants::State,
    origin: &Origin,
    method: &str,
) -> Result<Vec<u8>> {
    ensure_idle()?;
    if method == "settle" {
        state
            .closed
            .store(true, std::sync::atomic::Ordering::Release);
        json(gate.settle().map(action))
    } else {
        let receipt = gate.assess_access_withdrawal(origin.clone());
        json(object!({"audit_id":receipt.audit_id.get(),"decision":decision(&receipt.decision)}))
    }
}

pub(super) fn read_status(
    id: TargetId,
    journal: &Journal,
    enforced: &Mutex<Option<(Enforcement, bool)>>,
    method: &str,
) -> Result<Vec<u8>> {
    match method {
        "target" => json(target(id)),
        "policy" => json(services::POLICY_VERSION),
        "enforcement" => json(
            enforced
                .lock()
                .map_err(|_| Error::failed("enforcement state unavailable"))?
                .map(|(a, delivered)| object!({"action":action(a),"delivered":delivered})),
        ),
        "audit" => json(
            journal
                .log
                .snapshot()
                .map_err(Error::failed)?
                .iter()
                .map(audit)
                .collect::<Vec<_>>(),
        ),
        "delivery_failures" => json(journal.failed.load(std::sync::atomic::Ordering::Relaxed)),
        _ => Err(Error::unsupported()),
    }
}

pub(super) struct Bound(pub(super) Arc<Session>);
impl Endpoint for Bound {
    fn call(&mut self, method: &str, _input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "settle" | "withdraw" => {
                session_call(&self.0.gate, &self.0.state, &self.0.origin, method)
            }
            _ => read_status(self.0.state.id, &self.0.journal, &self.0.enforced, method),
        }
    }
}
