//! Keep the SDK's permission monitor and broker on the same live activation.
//! Only refresh may contact the host. All other operations are memory-only.
use crate::common::*;
use ::sandbox::{Local, Snapshot, Supervision};
use host::logging::{FailureAction, Logger, Warning};
use security_sdk::Mediator;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Clone)]
pub(crate) struct Supervisor {
    live: Mediator,
    local: Option<Local>,
    refresh: Option<Peer>,
    log: Option<Logger>,
    confirmed: Arc<AtomicBool>,
}

impl From<Mediator> for Supervisor {
    fn from(live: Mediator) -> Self {
        Self {
            live,
            local: None,
            refresh: None,
            log: None,
            confirmed: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl Supervisor {
    pub(super) fn local(live: Mediator, local: Local) -> Self {
        Self {
            local: Some(local),
            ..live.into()
        }
    }

    pub(super) fn new(live: Mediator, refresh: Option<Peer>, log: Logger) -> Self {
        Self {
            refresh,
            log: Some(log),
            ..live.into()
        }
    }

    pub(super) fn status(&self) -> Value {
        let binding = self.live.binding();
        json!({
            "owner": self.owner(),
            "scope": binding.scope,
            "revision": binding.revision,
            "level": self.level(),
            "snapshot": self.snapshot(),
            "active": self.active(),
            "confirmed": self.confirmed.load(Ordering::Acquire),
        })
    }
}

impl Supervision for Supervisor {
    fn owner(&self) -> Option<&str> {
        self.live.owner()
    }
    fn snapshot(&self) -> Snapshot<'_> {
        self.local
            .as_ref()
            .map_or_else(|| self.live.snapshot(), Supervision::snapshot)
    }
    fn active(&self) -> bool {
        self.live.active() && self.local.as_ref().is_none_or(Supervision::active)
    }
    fn stop(&self) {
        self.live.revoke();
        if let Some(local) = &self.local {
            local.stop();
        }
    }
    fn confirm(&self) {
        if self.active() {
            self.confirmed.store(true, Ordering::Release);
        }
    }
    fn allows(&self, interface: &str, major: u16, operation: &str) -> bool {
        self.live.allows(interface, major, operation)
            && self
                .local
                .as_ref()
                .is_none_or(|local| local.allows(interface, major, operation))
    }
    fn refresh(&self) -> bool {
        if !self.active() {
            return false;
        }
        if let Some(peer) = &self.refresh {
            let approved = json(self.status())
                .and_then(|request| peer.invoke("sandbox.refresh", &request))
                .and_then(|reply| parse::<bool>(&reply));
            if !matches!(approved, Ok(true)) {
                self.stop();
                if let Some(log) = &self.log {
                    let reason = if approved.is_err() {
                        "The host approval callback failed or returned an invalid reply"
                    } else {
                        "The host withdrew the deployment approval"
                    };
                    let _ = log.record_warning(Warning::new(
                        "Worker approval unavailable",
                        reason,
                        "This worker cannot start or continue. Its broker access has been withdrawn.",
                    ).for_operation("worker.refresh",FailureAction::FailOperation));
                }
                return false;
            }
        }
        self.active()
    }
}
