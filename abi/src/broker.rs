//! Trusted holder of a session registry. No operation takes a replacement
//! caller identity or adds to the caller grants after opening the endpoint.
use crate::{
    common::*,
    interfaces::{request, router},
};
use host::{
    interfaces::{Descriptor, capture_observer::Observation},
    session::StreamInfo,
};
use security_sdk::session::Subject;
use serde::Deserialize;
use serde_json::{Value, json as object};
use std::{
    num::NonZeroUsize,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use streaming_host_plugins::{
    ConfiguredPackage, Manager,
    interfaces::{
        CaptureDiagnostics, CaptureObserver, Grant, SessionInterfaces, SessionMonitor,
        SessionScope, WorkerAccess, WorkerAccount, WorkerMedia,
        recent_capture_observer_diagnostics,
    },
    services::{MemoryAuditRecorder, NetworkHost, StderrEmergencyLog},
    session_config::{self, Builtins},
};
mod display;
#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Builtin {
    owner: String,
    descriptor: Descriptor,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    caller: Option<String>,
    #[serde(default)]
    grants: Vec<Grant>,
    #[serde(default)]
    builtins: Vec<Builtin>,
    timeout_ms: Option<u32>,
    worker_account: Option<WorkerAccount>,
    database: Option<PathBuf>,
    graph: Option<PathBuf>,
    play: Option<TrustedPlay>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TrustedPlay {
    stream: StreamInfo,
    client: Option<String>,
    seat: Option<String>,
}
struct Broker {
    graph: SessionInterfaces,
    settings: Option<Manager>,
    caller: String,
    grants: Vec<Grant>,
    timeout: Duration,
    play: Option<(StreamInfo, Subject)>,
    sealed: bool,
    peer: Option<Peer>,
    monitor: Option<SessionMonitor>,
    observer: Option<CaptureObserver>,
}

fn provider(b: &Builtin, peer: Option<&Peer>) -> Result<Peer> {
    b.descriptor.validate().map_err(Error::invalid)?;
    let peer = peer
        .ok_or_else(|| Error::invalid("missing trusted provider callback"))?
        .clone();
    let owner = b.owner.clone();
    let id = b.descriptor.id.clone();
    let major = b.descriptor.major;
    Ok(Peer::new(move |method, bytes| {
        let mut request: Value = parse(bytes)?;
        request["owner"] = object!(owner);
        request["interface"] = object!(id);
        request["major"] = object!(major);
        peer.invoke(method, &json(request)?)
    }))
}

fn install(graph: &mut SessionInterfaces, builtin: Builtin, peer: Option<&Peer>) -> Result<()> {
    let target = provider(&builtin, peer)?;
    let d = builtin.descriptor;
    graph
        .register_builtin(&builtin.owner, &d.id.clone(), d.major, &[], move |_, _| {
            Ok(router(&d, &target)?)
        })
        .map_err(Error::failed)
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let c: Config = parse(config)?;
    let timeout = c.timeout_ms.unwrap_or(5000);
    if !(1..=5000).contains(&timeout) {
        return Err(Error::invalid("expected 1..5000 milliseconds"));
    }
    let caller = c.caller.unwrap_or_else(|| "moonlight".into());
    if c.play.is_some() && caller != "moonlight" {
        return Err(Error::invalid("PLAY requires the moonlight caller"));
    }
    let settings = c
        .database
        .as_deref()
        .map(Manager::open)
        .transpose()
        .map_err(Error::failed)?;
    let sealed = c.graph.is_some();
    let graph = if let Some(path) = c.graph {
        let settings = settings
            .clone()
            .ok_or_else(|| Error::invalid("a session graph requires a database"))?;
        if c.worker_account.is_some() || !path.is_absolute() {
            return Err(Error::invalid(
                "use an absolute graph path and the account in its configuration",
            ));
        }
        let mut factories = Builtins::new();
        for builtin in c.builtins {
            let target = provider(&builtin, peer.as_ref())?;
            let d = builtin.descriptor;
            factories
                .register(&builtin.owner, &d.id.clone(), d.major, &[], move |_, _| {
                    Ok(router(&d, &target)?)
                })
                .map_err(Error::failed)?;
        }
        let audit = Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(1024).unwrap()));
        let network = NetworkHost::new(audit, Arc::new(StderrEmergencyLog));
        session_config::load_with_builtins(&path, settings, network, factories)
            .map_err(Error::failed)?
    } else {
        let mut graph = SessionInterfaces::new(c.worker_account).map_err(Error::failed)?;
        if let Some(settings) = settings.clone() {
            graph = graph.with_settings(settings)
        }
        for builtin in c.builtins {
            install(&mut graph, builtin, peer.as_ref())?;
        }
        graph
    };
    Ok(Box::new(Broker {
        graph,
        settings,
        caller,
        grants: c.grants,
        timeout: Duration::from_millis(timeout.into()),
        play: c.play.map(|p| {
            (
                p.stream,
                Subject {
                    client: p.client,
                    seat: p.seat,
                },
            )
        }),
        sealed,
        peer,
        monitor: None,
        observer: None,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Signed {
    directory: PathBuf,
    package: ConfiguredPackage,
    scope: Option<SessionScope>,
}
impl Signed {
    fn verify(self) -> Result<streaming_host_plugins::VerifiedModule> {
        if !self.directory.is_absolute() {
            return Err(Error::invalid("absolute package directory required"));
        }
        let module = self
            .package
            .verify(&self.directory)
            .map_err(Error::failed)?
            .with_configured_drivers(self.package.drivers)
            .map_err(Error::failed)?;
        match self.scope {
            Some(scope) => module.with_session_scope(scope).map_err(Error::failed),
            None => Ok(module),
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Register {
    signed: Signed,
    interface: String,
    major: u16,
    operations: Option<Vec<String>>,
    #[serde(default)]
    access: WorkerAccess,
    #[serde(default)]
    media: WorkerMedia,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Consumer {
    signed: Signed,
    grants: Vec<Grant>,
    #[serde(default)]
    media: WorkerMedia,
}

impl Broker {
    fn configure(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        if self.sealed {
            return Err(Error::invalid("session graph is sealed"));
        }
        match method {
            "display" => display::install(&mut self.graph, self.peer.as_ref(), input)?,
            "builtin" => install(&mut self.graph, parse(input)?, self.peer.as_ref())?,
            "provider" | "layer" => {
                let r: Register = parse(input)?;
                let module = r.signed.verify()?;
                match (method, r.operations) {
                    ("provider", None) => self.graph.register_with_access(
                        &module,
                        &r.interface,
                        r.major,
                        &r.media,
                        &r.access,
                    ),
                    ("layer", Some(ops)) => self.graph.register_layer_with_access(
                        &module,
                        &r.interface,
                        r.major,
                        &ops,
                        &r.media,
                        &r.access,
                    ),
                    _ => return Err(Error::invalid("only a layer must supply operations")),
                }
                .map_err(Error::failed)?;
            }
            "unavailable" => {
                let (id, major, ops): (String, u16, Vec<String>) = parse(input)?;
                self.graph
                    .mark_layer_unavailable(&id, major, &ops)
                    .map_err(Error::failed)?;
            }
            "monitor" => {
                let monitor = SessionMonitor::default();
                self.graph
                    .register_session_monitor(monitor.clone())
                    .map_err(Error::failed)?;
                self.monitor = Some(monitor);
            }
            "hook" => self
                .graph
                .register_hook(parse(input)?)
                .map_err(Error::failed)?,
            "topic" => self
                .graph
                .register_topic(parse(input)?)
                .map_err(Error::failed)?,
            "delegate" => self
                .graph
                .delegate_service(parse(input)?)
                .map_err(Error::failed)?,
            "delegate_deferred" => self
                .graph
                .delegate_deferred(parse(input)?)
                .map_err(Error::failed)?,
            _ => return Err(Error::unsupported()),
        }
        json(())
    }
    fn monitor(&self) -> Result<&SessionMonitor> {
        self.monitor
            .as_ref()
            .ok_or_else(|| Error::invalid("no monitor"))
    }
    fn seal(&mut self) {
        self.graph.activate();
        self.sealed = true;
    }
}
impl Endpoint for Broker {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "activate" => self.seal(),
            "record" => self.monitor()?.record(parse(input)?),
            "snapshot" => return json(self.monitor()?.snapshot()),
            "owner" => {
                let (id, major): (String, u16) = parse(input)?;
                return json(self.graph.provider_owner(&id, major));
            }
            "hook_grants" => return json(self.graph.hook_grants(&parse::<String>(input)?)),
            "slots" => return json(self.graph.processing_slots(parse(input)?)),
            "lease" => {
                let (hook, id, major, op): (String, String, u16, String) = parse(input)?;
                let lease = match &self.play {
                    Some((stream, subject)) => self
                        .graph
                        .plan_lease_for_play(&hook, &id, major, &op, stream, subject),
                    None => self.graph.plan_lease(&hook, &id, major, &op),
                };
                return json(lease.map(|l| object!({"active":l.active(),"slots":l.slots()})));
            }
            "audit" => {
                return json(
                    self.graph
                        .recent_calls()
                        .into_iter()
                        .map(audit)
                        .collect::<Vec<_>>(),
                );
            }
            #[cfg(windows)]
            "display.targets" => {
                return json(
                    streaming_host_plugins::interfaces::display::active_targets()
                        .map_err(Error::failed)?,
                );
            }
            "consumer" => {
                let c: Consumer = parse(input)?;
                let module = c.signed.verify()?;
                self.seal();
                let db = self
                    .settings
                    .as_ref()
                    .ok_or_else(|| Error::invalid("consumer requires database"))?
                    .database();
                self.graph
                    .run_consumer_with_media(db, &module, &c.grants, &c.media)
                    .map_err(Error::failed)?;
            }
            "observer.start" => {
                if self.observer.is_some() {
                    return Err(Error::invalid("observer active"));
                }
                let module = parse::<Signed>(input)?.verify()?;
                self.observer = Some(
                    self.graph
                        .launch_capture_observer(&module)
                        .map_err(Error::failed)?,
                );
            }
            "observer.observe" => {
                let observation: Observation = parse(input)?;
                self.observer
                    .as_mut()
                    .ok_or_else(|| Error::invalid("no observer"))?
                    .observe(&observation, Instant::now() + self.timeout)?;
            }
            "observer.stop" => {
                self.observer.take();
            }
            "observer.diagnostics" => {
                CaptureDiagnostics::stderr().flush();
                let recent = recent_capture_observer_diagnostics();
                let diagnostics = recent
                    .into_iter()
                    .map(|d| {
                        object!({
                            "owner":d.owner,
                            "diagnostic":d.diagnostic
                        })
                    })
                    .collect::<Vec<_>>();
                return json(diagnostics);
            }
            m if m.starts_with("service.") => {
                self.seal();
                let method = &m["service.".len()..];
                let end = Instant::now() + self.timeout;
                return if let Some((stream, subject)) = &self.play {
                    request(
                        &self
                            .graph
                            .builtin_for_play(&self.grants, stream, subject, end)
                            .map_err(Error::failed)?,
                        method,
                        input,
                    )
                } else {
                    request(
                        &self
                            .graph
                            .builtin_until(&self.caller, &self.grants, end)
                            .map_err(Error::failed)?,
                        method,
                        input,
                    )
                };
            }
            _ => return self.configure(method, input),
        }
        json(())
    }
}

fn audit(a: streaming_host_plugins::interfaces::CallAudit) -> Value {
    let chain = a
        .chain
        .into_iter()
        .map(|p| {
            object!({
                "owner":p.owner, "level":format!("{:?}",p.level),
                "revision":p.revision,"entry":p.entry
            })
        })
        .collect::<Vec<_>>();
    object!({
        "stage":format!("{:?}",a.stage),"effect":a.effect,"delegated":a.delegated,
        "decision":format!("{:?}",a.decision),"chain":chain
    })
}
