//! Operator-pinned graph and worker paths. Identities and grants bind at open.
use super::{Database, Error, Peer, Result, VerifiedModule, json, parse, sdk};
use crate::{common::shared, network::Authority};
use host::interfaces::Descriptor;
use sdk::{
    ConfiguredPackage, Manager,
    interfaces::{Grant, SessionInterfaces},
    permissions::RootTrust,
    services::{MemoryAuditRecorder, NetworkHost, StderrEmergencyLog},
    session_config::{self, Builtins},
};
use serde::Deserialize;
use std::path::PathBuf;
use std::{num::NonZeroUsize, sync::Arc};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Configured {
    pub package: ConfiguredPackage,
    pub directory: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Builtin {
    name: String,
    descriptor: Descriptor,
    #[serde(default)]
    init: bool,
    #[serde(default)]
    grants: Vec<Grant>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Config {
    path: PathBuf,
    #[serde(default)]
    startup_args: Vec<String>,
    #[serde(default)]
    builtins: Vec<Builtin>,
    caller: Option<String>,
    #[serde(default)]
    consumer_grants: Vec<Grant>,
    #[serde(default)]
    grants: Vec<Grant>,
}

pub(super) struct Host {
    network: Arc<Authority>,
    graph: Option<SessionInterfaces>,
    trust: RootTrust,
    peer: Option<Peer>,
}

impl Host {
    pub(super) fn new(config: Option<&Config>, peer: Option<Peer>, local: bool) -> Result<Self> {
        let args = config
            .map(|c| c.startup_args.as_slice())
            .unwrap_or_default();
        if !args.is_empty() && !local {
            return Err(Error::invalid("local operator startup arguments required"));
        }
        let (trust, rest) = sdk(RootTrust::parse_prefix(args))?;
        if !rest.is_empty() {
            return Err(Error::invalid("expected only startup pins"));
        }
        Ok(Self {
            network: shared::<Authority>().unwrap_or_else(|| {
                let audit = Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(256).unwrap()));
                Arc::new(Authority {
                    host: NetworkHost::new(audit.clone(), Arc::new(StderrEmergencyLog)),
                    audit,
                })
            }),
            graph: None,
            trust,
            peer,
        })
    }

    fn graph(&self) -> Result<&SessionInterfaces> {
        self.graph
            .as_ref()
            .ok_or_else(|| Error::invalid("load the session graph first"))
    }

    fn load(&mut self, c: &Config, db: &Database) -> Result<()> {
        if self.graph.is_some() {
            return Err(Error::invalid("close the existing graph first"));
        }
        let mut builtins = Builtins::new();
        for b in &c.builtins {
            b.descriptor.validate().map_err(Error::invalid)?;
            let peer = self
                .peer
                .as_ref()
                .ok_or_else(|| Error::invalid("missing builtin provider callback"))?;
            let name = b.name.clone();
            let peer = peer.clone();
            let descriptor = b.descriptor.clone();
            let init = b.init;
            sdk(builtins.register(
                &b.name,
                &b.descriptor.id,
                b.descriptor.major,
                &b.grants,
                move |context, services| {
                    if init {
                        let lifecycle = peer.prefixed(&format!("{name}."));
                        let reply =
                            crate::state::context::run(&lifecycle, &json(&descriptor)?, context)?;
                        parse::<()>(&reply)?;
                    }
                    let bound = Peer::new(move |method, input| {
                        peer.invoke_bound(
                            &format!("{name}.{method}"),
                            input,
                            |operation, payload| {
                                crate::interfaces::request(services.as_ref(), operation, payload)
                            },
                        )
                    });
                    Ok(crate::interfaces::router(&descriptor, &bound)?)
                },
            ))?;
        }
        self.graph = Some(sdk(session_config::load_with_policy(
            &c.path,
            Manager::new(db.clone()),
            self.network.host.clone(),
            builtins,
            &self.trust,
        ))?);
        Ok(())
    }

    pub(super) fn call(
        &mut self,
        method: &str,
        input: &[u8],
        db: &Database,
        config: &super::Config,
        module: Option<&VerifiedModule>,
    ) -> Result<Vec<u8>> {
        let c = config
            .session
            .as_ref()
            .ok_or_else(|| Error::invalid("missing host graph configuration"))?;
        match method {
            "audit" => {
                let events = self.network.audit.snapshot().map_err(Error::failed)?;
                json(
                    events
                        .iter()
                        .map(|e| {
                            json!({
                                "audit_id": e.id.get(),
                                "plugin": e.origin.plugin,
                                "reason": e.condition.reason.as_str(),
                                "decision": format!("{:?}", e.decision)
                            })
                        })
                        .collect::<Vec<_>>(),
                )
            }
            "review" => json(sdk(session_config::review(db, &c.path))?),
            "packages" => json(
                sdk(session_config::packages(&c.path))?
                    .into_iter()
                    .map(|p| json!({"id":p.id,"drivers":p.drivers,"managed":p.updates.is_some()}))
                    .collect::<Vec<_>>(),
            ),
            "release_lock" => json(sdk(session_config::release_lock(&c.path))?),
            "load" => {
                self.load(c, db)?;
                json(())
            }
            "register" => {
                let (interface, major): (String, u16) = parse(input)?;
                let module = module.ok_or_else(|| Error::invalid("verify a provider first"))?;
                let graph = self
                    .graph
                    .as_mut()
                    .ok_or_else(|| Error::invalid("load the session graph first"))?;
                sdk(graph.register(module, &interface, major))?;
                json(())
            }
            "provider_owner" => {
                let (interface, major): (String, u16) = parse(input)?;
                json(self.graph()?.provider_owner(&interface, major))
            }
            "run_consumer" => {
                let module = module.ok_or_else(|| Error::invalid("verify a consumer first"))?;
                sdk(self.graph()?.run_consumer(db, module, &c.consumer_grants))?;
                json(())
            }
            "run" => {
                if self.graph.is_some() {
                    return Err(Error::invalid(
                        "close the live graph before one-shot launch",
                    ));
                }
                let database = config
                    .database
                    .as_ref()
                    .ok_or_else(|| Error::invalid("one-shot run requires persistent database"))?;
                sdk(session_config::run_with_trust(
                    database,
                    &c.path,
                    &self.trust,
                ))?;
                json(())
            }
            "close" => {
                self.graph.take();
                json(())
            }
            _ => {
                let op = method
                    .strip_prefix("service.")
                    .ok_or_else(Error::unsupported)?;
                let caller = c
                    .caller
                    .as_ref()
                    .ok_or_else(|| Error::invalid("missing bound caller"))?;
                let service = sdk(self.graph()?.builtin(caller, &c.grants))?;
                crate::interfaces::request(&service, op, input)
            }
        }
    }
}
