//! Probes only. The embedding host owns authorization and OS resources.
use super::*;
use host::session::{LaunchTarget, Workload, desktop};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

impl Session {
    pub(super) fn probe(&self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        if method == "desktop.resources" {
            let name: String = parse(input)?;
            let selected = desktop::Resource::MANAGED
                .iter()
                .find(|slot| slot.name() == name)
                .ok_or_else(|| Error::invalid("unknown desktop provider slot"))?;
            return json(
                selected
                    .claims()
                    .iter()
                    .map(|resource| resource.name())
                    .collect::<Vec<_>>(),
            );
        }
        let peer = self.filters.peer.as_ref().ok_or_else(Error::unsupported)?;
        match method {
            "launch.current" => {
                let key: Option<String> = parse(&peer.invoke("session.launch.current", &[])?)?;
                json(LaunchTarget::resolve_key(move || key))
            }
            "workload.generation" | "workload.owns" => {
                let failed = Arc::new(AtomicBool::new(false));
                let first = failed.clone();
                let second = failed.clone();
                let active = peer.clone();
                let member = peer.clone();
                let workload = Workload::new(
                    move || {
                        active
                            .invoke("session.workload.generation", &[])
                            .and_then(|v| parse::<Option<u64>>(&v))
                            .unwrap_or_else(|_| {
                                first.store(true, Ordering::Release);
                                None
                            })
                    },
                    move |pid, created| {
                        json((pid, created))
                            .and_then(|args| member.invoke("session.workload.member", &args))
                            .and_then(|v| parse::<bool>(&v))
                            .unwrap_or_else(|_| {
                                second.store(true, Ordering::Release);
                                false
                            })
                    },
                );
                let reply = if method == "workload.owns" {
                    let (generation, pid, created) = parse(input)?;
                    json(workload.owns(generation, pid, created))
                } else {
                    json(workload.generation())
                };
                if failed.load(Ordering::Acquire) {
                    return Err(Error::failed("workload probe failed"));
                }
                reply
            }
            _ => Err(Error::unsupported()),
        }
    }
}
