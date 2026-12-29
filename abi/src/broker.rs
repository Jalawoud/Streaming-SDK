//! Trusted holder of a session registry. No operation takes a replacement
//! caller identity or adds to the caller grants after opening the endpoint.
use crate::{
    common::*,
    interfaces::{request, router},
};
use host::{
    interfaces::{
        Descriptor, MethodRef, Requirement, Services, capture_observer::Observation, worker::Router,
    },
    lifecycle::ProviderContext,
    logging::{Diagnostic, Logger},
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
    ConfiguredPackage, Database, Manager,
    interfaces::{
        CaptureDiagnostics, CaptureObserver, Grant, SessionInterfaces, SessionMonitor,
        SessionScope, WorkerAccess, WorkerAccount, WorkerMedia,
        recent_capture_observer_diagnostics,
    },
    services::{MemoryAuditRecorder, NetworkHost, StderrEmergencyLog},
    session_config::{self, Builtins},
};
mod display;
#[cfg(any(target_os = "linux", windows))]
mod media;
#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Builtin {
    owner: String,
    descriptor: Descriptor,
    #[serde(default)]
    init: bool,
    #[serde(default)]
    grants: Vec<Grant>,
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
    #[serde(default)]
    observer_sink: bool,
    #[serde(default)]
    share_network: bool,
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
/// Shares a sealed registry with trusted adapters, never the issuer's
/// settings manager or authority to select additional worker packages.
pub(crate) struct Graph {
    graph: Arc<SessionInterfaces>,
    caller: String,
    grants: Vec<Grant>,
    timeout: Duration,
    play: Option<(StreamInfo, Subject)>,
}

impl Graph {
    // SessionPlugins supplies the moonlight caller and derives every
    // participant grant. A shared registry cannot authorize either by itself.
    pub(crate) fn session_hooks(&self) -> Result<Arc<SessionInterfaces>> {
        let mut required = [host::session::PREPARE.name(), host::session::EVENT.name()]
            .into_iter()
            .filter_map(|name| self.graph.hook_grants(name))
            .flatten();
        if self.caller != "moonlight"
            || self.play.is_some()
            || required.any(|grant| !self.grants.contains(&grant))
        {
            return Err(Error::invalid("shared caller cannot provide session hooks"));
        }
        Ok(self.graph.clone())
    }
}

struct Broker {
    graph: Arc<SessionInterfaces>,
    imported: bool,
    settings: Option<Manager>,
    caller: String,
    grants: Vec<Grant>,
    timeout: Duration,
    play: Option<(StreamInfo, Subject)>,
    sealed: bool,
    peer: Option<Peer>,
    monitor: Option<SessionMonitor>,
    observer: Option<CaptureObserver>,
    diagnostics: Option<CaptureDiagnostics>,
    #[cfg(any(target_os = "linux", windows))]
    network: Option<NetworkHost>,
    audit: Option<Arc<MemoryAuditRecorder>>,
    #[cfg(any(target_os = "linux", windows))]
    media: media::Media,
}

/// Build on the SDK-owned thread so the reverse service inherits only the
/// registered provider's live CallId, grants, and active upstream call chain.
fn provider(
    b: &Builtin,
    peer: Option<&Peer>,
) -> Result<
    impl FnOnce(&ProviderContext, Arc<dyn Services>) -> host::stream::ProviderResult<Router<'static>>
    + Send
    + use<>,
> {
    b.descriptor.validate().map_err(Error::invalid)?;
    let peer = peer
        .ok_or_else(|| Error::invalid("missing trusted provider callback"))?
        .clone();
    let owner = b.owner.clone();
    let descriptor = b.descriptor.clone();
    let init = b.init;
    Ok(
        move |context: &ProviderContext, services: Arc<dyn Services>| {
            let lifecycle = peer.prefixed(&format!("{owner}."));
            if init {
                let result = crate::state::context::run(&lifecycle, &json(&descriptor)?, context)?;
                parse::<()>(&result)?;
            }
            let id = descriptor.id.clone();
            let major = descriptor.major;
            let target = Peer::new(move |method, bytes| {
                if method.starts_with("worker.") {
                    // Helper jobs are opaque bytes. Forward only the SDK's worker
                    // context, never the provider's outbound grants.
                    return lifecycle.invoke_bound(method, bytes, |_, _| Err(Error::unsupported()));
                }
                let mut args: Value = parse(bytes)?;
                args["owner"] = object!(owner);
                args["interface"] = object!(id);
                args["major"] = object!(major);
                peer.invoke_bound(method, &json(args)?, |operation, input| {
                    request(services.as_ref(), operation, input)
                })
            });
            Ok(router(&descriptor, &target)?)
        },
    )
}

fn install(graph: &mut SessionInterfaces, builtin: Builtin, peer: Option<&Peer>) -> Result<()> {
    let factory = provider(&builtin, peer)?;
    graph
        .register_builtin(
            &builtin.owner,
            &builtin.descriptor.id,
            builtin.descriptor.major,
            &builtin.grants,
            factory,
        )
        .map_err(Error::failed)
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let db = shared::<Database>();
    let manager = shared::<Manager>();
    let authority = shared::<crate::network::Authority>();
    if let Some(bound) = shared::<Graph>() {
        if !parse::<serde_json::Map<String, Value>>(config)?.is_empty()
            || db.is_some()
            || manager.is_some()
            || authority.is_some()
            || peer.is_some()
        {
            return Err(Error::invalid(
                "a sealed graph has a fixed identity and configuration",
            ));
        }
        return Ok(Box::new(Broker {
            graph: bound.graph.clone(),
            imported: true,
            caller: bound.caller.clone(),
            grants: bound.grants.clone(),
            timeout: bound.timeout,
            play: bound.play.clone(),
            sealed: true,
            peer: None,
            settings: None,
            monitor: None,
            observer: None,
            diagnostics: None,
            audit: None,
            #[cfg(any(target_os = "linux", windows))]
            network: None,
            #[cfg(any(target_os = "linux", windows))]
            media: media::Media::default(),
        }));
    }
    let c: Config = parse(config)?;
    let timeout = c.timeout_ms.unwrap_or(5000);
    if !(1..=5000).contains(&timeout) {
        return Err(Error::invalid("expected 1..5000 milliseconds"));
    }
    let caller = c.caller.unwrap_or_else(|| "moonlight".into());
    Requirement::new(&caller, 1, 0)
        .validate()
        .map_err(Error::invalid)?;
    for grant in &c.grants {
        Requirement::new(&grant.interface, grant.major, 0)
            .validate_call(&grant.operation, "")
            .map_err(Error::invalid)?;
    }
    if c.play.is_some() && caller != "moonlight" {
        return Err(Error::invalid("PLAY requires the moonlight caller"));
    }
    let diagnostics = if c.observer_sink {
        let sink = peer
            .as_ref()
            .ok_or_else(|| Error::invalid("observer sink requires a peer"))?
            .clone();
        Some(CaptureDiagnostics::with_sink(Logger::with_diagnostics(
            move |record| {
                sink.invoke("observer.diagnostic", &serde_json::to_vec(record)?)
                    .map(|_| ())
                    .map_err(|_| std::io::Error::other("capture diagnostic delivery failed"))
            },
        )))
    } else {
        None
    };
    let (audit, network) = if let Some(owner) = authority {
        (Some(owner.audit.clone()), Some(owner.host.clone()))
    } else if c.share_network || c.graph.is_some() {
        let audit = Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(1024).unwrap()));
        let network = NetworkHost::new(audit.clone(), Arc::new(StderrEmergencyLog));
        (Some(audit), Some(network))
    } else {
        (None, None)
    };
    let settings = match (manager, db, c.database.as_deref()) {
        (Some(manager), None, None) => Some((*manager).clone()),
        (None, Some(db), None) => Some(Manager::new((*db).clone())),
        (None, None, path) => path.map(Manager::open).transpose().map_err(Error::failed)?,
        _ => {
            return Err(Error::invalid(
                "choose one manager, database or private path",
            ));
        }
    };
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
            let factory = provider(&builtin, peer.as_ref())?;
            factories
                .register(
                    &builtin.owner,
                    &builtin.descriptor.id,
                    builtin.descriptor.major,
                    &builtin.grants,
                    factory,
                )
                .map_err(Error::failed)?;
        }
        let host = network
            .clone()
            .ok_or_else(|| Error::failed("missing session network"))?;
        session_config::load_with_builtins(&path, settings, host, factories)
            .map_err(Error::failed)?
    } else {
        let mut graph = match &network {
            Some(net) => SessionInterfaces::with_network(c.worker_account, net.clone()),
            None => SessionInterfaces::new(c.worker_account),
        }
        .map_err(Error::failed)?;
        if let Some(settings) = settings.clone() {
            graph = graph.with_settings(settings)
        }
        for builtin in c.builtins {
            install(&mut graph, builtin, peer.as_ref())?;
        }
        graph
    };
    Ok(Box::new(Broker {
        graph: Arc::new(graph),
        imported: false,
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
        diagnostics,
        audit,
        #[cfg(any(target_os = "linux", windows))]
        network,
        #[cfg(any(target_os = "linux", windows))]
        media: media::Media::default(),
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
    access: Option<WorkerAccess>,
    media: Option<WorkerMedia>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Consumer {
    signed: Signed,
    grants: Vec<Grant>,
    media: Option<WorkerMedia>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Callback {
    owner: String,
    entry: Grant,
    #[serde(default)]
    min_minor: u16,
    target: Requirement,
    operation: String,
}

fn record(logger: Logger, value: Diagnostic) -> Result<Vec<u8>> {
    match value {
        Diagnostic::Failure(f) => logger.record(f),
        Diagnostic::Warning(w) => logger.record_warning(w),
        Diagnostic::Log(l) => logger.record_log(l),
    }?;
    json(())
}

impl Broker {
    fn configure(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        if self.sealed {
            return Err(Error::invalid("session graph is sealed"));
        }
        let graph =
            Arc::get_mut(&mut self.graph).ok_or_else(|| Error::invalid("graph already shared"))?;
        match method {
            "display" => display::install(graph, self.peer.as_ref(), input)?,
            "builtin" => install(graph, parse(input)?, self.peer.as_ref())?,
            "provider" | "layer" | "layer.retryable" => {
                let r: Register = parse(input)?;
                let module = r.signed.verify()?;
                let id = &r.interface;
                let major = r.major;
                let registered = match (method, r.operations, r.media, r.access) {
                    ("provider", None, None, None) => graph.register(&module, id, major),
                    ("provider", None, Some(media), None) => {
                        graph.register_with_media(&module, id, major, &media)
                    }
                    ("provider", None, media, Some(access)) => graph.register_with_access(
                        &module,
                        id,
                        major,
                        &media.unwrap_or_default(),
                        &access,
                    ),
                    ("layer", Some(ops), media, None) => graph.register_configured_layer(
                        (&module).into(),
                        id,
                        major,
                        &ops,
                        &media.unwrap_or_default(),
                    ),
                    ("layer", Some(ops), media, Some(access)) => graph.register_layer_with_access(
                        &module,
                        id,
                        major,
                        &ops,
                        &media.unwrap_or_default(),
                        &access,
                    ),
                    ("layer.retryable", Some(ops), media, None) => {
                        graph.register_layer(&module, id, major, &ops, &media.unwrap_or_default())
                    }
                    _ => {
                        return Err(Error::invalid(
                            "layers require operations, retryable layers cannot request outbound access",
                        ));
                    }
                };
                registered.map_err(Error::failed)?;
            }
            "unavailable" => {
                let (id, major, ops): (String, u16, Vec<String>) = parse(input)?;
                graph
                    .mark_layer_unavailable(&id, major, &ops)
                    .map_err(Error::failed)?;
            }
            "monitor" => {
                let monitor = SessionMonitor::default();
                graph
                    .register_session_monitor(monitor.clone())
                    .map_err(Error::failed)?;
                self.monitor = Some(monitor);
            }
            "hook" => graph.register_hook(parse(input)?).map_err(Error::failed)?,
            "topic" => graph.register_topic(parse(input)?).map_err(Error::failed)?,
            "delegate" => graph
                .delegate_service(parse(input)?)
                .map_err(Error::failed)?,
            "delegate_deferred" => graph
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
    fn share(&self, name: &str) -> Result<Shared> {
        match name {
            "graph" if self.sealed => Ok(Shared::new(Graph {
                graph: self.graph.clone(),
                caller: self.caller.clone(),
                grants: self.grants.clone(),
                timeout: self.timeout,
                play: self.play.clone(),
            })),
            "graph" => Err(Error::invalid("activate the graph before sharing")),
            _ => Err(Error::unsupported()),
        }
    }
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        if self.imported
            && !method.starts_with("service.")
            && !matches!(
                method,
                "owner" | "hook_grants" | "slots" | "lease" | "callback.permits" | "audit"
            )
        {
            return Err(Error::unsupported());
        }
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
            "callback.permits" => {
                let c: Callback = parse(input)?;
                let entry = MethodRef::<Value, Value>::new(
                    &c.entry.interface,
                    c.entry.major,
                    c.min_minor,
                    &c.entry.operation,
                );
                entry
                    .requirement()
                    .validate_call(entry.operation, "")
                    .map_err(Error::invalid)?;
                c.target
                    .validate_call(&c.operation, "")
                    .map_err(Error::invalid)?;
                return json(
                    self.grants.contains(&c.entry)
                        && self.graph.permits_callback_service(
                            &format!("builtin:{}", self.caller),
                            entry,
                            &c.owner,
                            &c.target,
                            &c.operation,
                        ),
                );
            }
            "network.audit" => {
                let events = self
                    .audit
                    .as_ref()
                    .ok_or_else(|| Error::invalid("network sharing disabled"))?
                    .snapshot()
                    .map_err(Error::failed)?;
                return json(events.into_iter().map(|e|object!({
                    "audit_id":e.id.get(),"plugin":e.origin.plugin,"reason":e.condition.reason.as_str()
                })).collect::<Vec<_>>());
            }
            #[cfg(any(target_os = "linux", windows))]
            m if m.starts_with("encoder.") || m.starts_with("processor.") => {
                return self
                    .media
                    .call(m, input, self.settings.as_ref(), self.network.as_ref());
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
                match c.media {
                    Some(media) => self
                        .graph
                        .run_consumer_with_media(db, &module, &c.grants, &media),
                    None => self.graph.run_consumer(db, &module, &c.grants),
                }
                .map_err(Error::failed)?;
            }
            "observer.start" => {
                if self.observer.is_some() {
                    return Err(Error::invalid("observer active"));
                }
                let module = parse::<Signed>(input)?.verify()?;
                self.observer = Some(
                    match &self.diagnostics {
                        Some(d) => self
                            .graph
                            .launch_capture_observer_with_diagnostics(&module, d),
                        None => self.graph.launch_capture_observer(&module),
                    }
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
            "observer.log" => {
                let (owner, diagnostic): (String, Diagnostic) = parse(input)?;
                Requirement::new(&owner, 1, 0)
                    .validate()
                    .map_err(Error::invalid)?;
                let diagnostics = self
                    .diagnostics
                    .clone()
                    .unwrap_or_else(CaptureDiagnostics::stderr);
                return record(diagnostics.logger(owner), diagnostic);
            }
            "observer.flush" | "observer.diagnostics" => {
                self.diagnostics
                    .clone()
                    .unwrap_or_else(CaptureDiagnostics::stderr)
                    .flush();
                if method == "observer.flush" {
                    return json(());
                }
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
            "service.default" => {
                if self.play.is_some() {
                    return Err(Error::invalid("a PLAY caller requires its bound context"));
                }
                let (method, arg): (String, Value) = parse(input)?;
                self.seal();
                return request(
                    &self
                        .graph
                        .builtin(&self.caller, &self.grants)
                        .map_err(Error::failed)?,
                    &method,
                    &json(arg)?,
                );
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
