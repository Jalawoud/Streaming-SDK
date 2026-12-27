//! Host-owned graph, session watches and settings-backed, per-instance stages.
use crate::{common::*, state::context::run_named};
use host::{
    lifecycle::{CleanupFailure, CleanupResult, ProviderContext, ProviderScope},
    logging::Logger,
    outcome::{Completion, Decision},
    session::{ApplicationPhase, SessionEvent, SessionHooks, StreamHooks, StreamInfo, StreamPlan},
    stream::{FeedbackHooks, GamepadFeedback, InputEvent, InputHooks, ProviderResult},
};
use serde::Deserialize;
use serde_json::json as object;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use streaming_host_plugins::{
    Database, Manager,
    extensions::{Bindings, Extensions, Watch},
};
mod media;
mod providers;
use providers::{Application, ApplicationFactory, Bound, ProviderConfig, Providers};
#[cfg(target_os = "linux")]
mod observers;
mod stage;
#[cfg(test)]
mod tests;

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Config {
    database: Option<PathBuf>,
    diagnostics: bool,
    #[cfg(any(target_os = "linux", windows))]
    graph: Option<PathBuf>,
    #[cfg(any(target_os = "linux", windows))]
    require_session_hooks: bool,
    #[cfg(any(target_os = "linux", windows))]
    monitor: bool,
    listeners: Vec<Listener>,
    application_hooks: Vec<String>,
    input_hooks: Vec<Hook>,
    media_hooks: Vec<Hook>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Begin {
    stream: StreamInfo,
    remaining_ms: u32,
    #[cfg(any(target_os = "linux", windows))]
    #[serde(default)]
    secondary: bool,
}
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Listener {
    Name(String),
    Configured { name: String, cleanup: bool },
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Hook {
    Name(String),
    Configured { name: String, scoped: bool },
}

struct Registry {
    registry: Extensions,
    logger: Logger,
    #[cfg(any(target_os = "linux", windows))]
    graph: Option<std::sync::Arc<streaming_host_plugins::interfaces::SessionInterfaces>>,
}

struct Attempt {
    providers: Providers,
    watch: Watch,
}

struct Host {
    application: Option<Application>,
    current: Option<Attempt>,
    paused: Option<Watch>,
    registry: Extensions,
    logger: Logger,
    peer: Option<Peer>,
    stages: stage::Stages,
    #[cfg(target_os = "linux")]
    observers: Option<streaming_host_plugins::observers::CaptureObservers>,
    #[cfg(any(target_os = "linux", windows))]
    graph: Option<std::sync::Arc<streaming_host_plugins::interfaces::SessionInterfaces>>,
}

struct Callback {
    cleanup: bool,
    scoped: bool,
    name: String,
    peer: Peer,
}
impl Callback {
    fn call<T: serde::de::DeserializeOwned>(
        &self,
        op: &str,
        data: impl serde::Serialize,
        context: &ProviderContext,
        decision: &mut Decision,
    ) -> ProviderResult<T> {
        let bytes = run_named(
            &self.peer,
            &format!("extensions.{op}/{}", self.name),
            &json(data)?,
            context,
        )?;
        let reply: Completion<std::result::Result<T, ()>> = parse(&bytes)?;
        *decision = reply.decision;
        reply.result.map_err(|_| "extension callback failed".into())
    }
}
impl SessionHooks for Callback {
    fn cleanup(&mut self) -> CleanupResult {
        if self.cleanup {
            self.peer
                .invoke(&format!("extensions.cleanup/{}", self.name), &[])
                .map_err(|_| CleanupFailure::new("Session listener cleanup failed"))?;
        }
        Ok(())
    }

    fn prepare(
        &mut self,
        info: &StreamInfo,
        context: &ProviderContext,
        d: &mut Decision,
    ) -> ProviderResult<StreamPlan> {
        self.call("prepare", info, context, d)
    }
    fn event(
        &mut self,
        event: &SessionEvent,
        context: &ProviderContext,
        d: &mut Decision,
    ) -> ProviderResult<()> {
        self.call("event", event, context, d)
    }
}

impl StreamHooks for Callback {
    fn input(
        &self,
        stream: &StreamInfo,
        context: &ProviderContext,
        input: &mut InputHooks,
        feedback: &mut FeedbackHooks,
    ) {
        if !self.open_provider("input", stream, context) {
            return;
        }
        let peer = self.peer.clone();
        let method = format!("extensions.input/{}", self.name);
        input.push_named(&self.name, move |event, next, _| {
            let transformed = peer.invoke(&method, &json(event)?)?;
            next.call(parse(&transformed)?)
        });
        let peer = self.peer.clone();
        let method = format!("extensions.feedback/{}", self.name);
        feedback.push_named(&self.name, move |(), next, _| {
            let transformed = peer.invoke(&method, &json(next.call(())?)?)?;
            Ok(parse(&transformed)?)
        });
    }
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let inherited = shared::<Registry>();
    if let Some(bound) = shared::<Bound>() {
        let config: ProviderConfig = parse(config)?;
        if inherited.is_some() || shared::<Manager>().is_some() || shared::<Database>().is_some() {
            return Err(Error::invalid("open a bound provider without other owners"));
        }
        #[cfg(any(target_os = "linux", windows))]
        if shared::<crate::broker::Graph>().is_some() {
            return Err(Error::invalid("a bound provider cannot replace its graph"));
        }
        return Ok(Box::new(Providers::new(
            bound.bindings.clone(),
            bound.logger.clone(),
            peer,
            Some(config.provider),
        )));
    }
    let c: Config = parse(config)?;
    if inherited.is_some()
        && (c.diagnostics
            || !c.listeners.is_empty()
            || !c.input_hooks.is_empty()
            || !c.application_hooks.is_empty()
            || !c.media_hooks.is_empty())
    {
        return Err(Error::invalid(
            "a shared registry retains its diagnostics, listeners and factories",
        ));
    }
    #[cfg(any(target_os = "linux", windows))]
    if inherited.is_some()
        && (c.monitor
            || c.graph.is_some()
            || c.require_session_hooks
            || shared::<crate::broker::Graph>().is_some())
    {
        return Err(Error::invalid(
            "a shared registry retains its graph and monitor",
        ));
    }
    let logger = if let Some(owner) = &inherited {
        owner.logger.clone()
    } else if c.diagnostics {
        let sink = peer
            .clone()
            .ok_or_else(|| Error::invalid("diagnostics require a trusted peer"))?;
        Logger::with_diagnostics(move |entry| {
            sink.invoke("extensions.diagnostic", &serde_json::to_vec(entry)?)
                .map(|_| ())
                .map_err(|_| std::io::Error::other("extension diagnostic was dropped"))
        })
    } else {
        Logger::stderr("streaming.extensions")
    };
    let manager = match (shared::<Manager>(), shared::<Database>(), c.database) {
        (Some(manager), None, None) => (*manager).clone(),
        (None, Some(db), None) => Manager::new((*db).clone()),
        (None, None, Some(path)) if path.is_absolute() => {
            Manager::open(&path).map_err(Error::failed)?
        }
        (None, None, None) => Manager::new(Database::in_memory().map_err(Error::failed)?),
        (None, None, Some(_)) => {
            return Err(Error::invalid("trusted absolute database path required"));
        }
        _ => {
            return Err(Error::invalid(
                "supply one database path, manager or database owner",
            ));
        }
    };
    let mut registry = inherited
        .as_ref()
        .map(|owner| owner.registry.clone())
        .unwrap_or_default();
    let callback = |hook: Hook| -> Result<Callback> {
        let (name, scoped) = match hook {
            Hook::Name(name) => (name, false),
            Hook::Configured { name, scoped } => (name, scoped),
        };
        if !host::launch::identifier(&name) {
            return Err(Error::invalid("invalid extension name"));
        }
        Ok(Callback {
            cleanup: false,
            scoped,
            name,
            peer: peer
                .clone()
                .ok_or_else(|| Error::invalid("missing extension peer"))?,
        })
    };
    if c.listeners.len() > 32
        || c.input_hooks.len() > 32
        || c.media_hooks.len() > 32
        || c.application_hooks.len() > 32
    {
        return Err(Error::invalid("too many extension groups"));
    }
    for listener in c.listeners {
        let (name, cleanup) = match listener {
            Listener::Name(name) => (name, false),
            Listener::Configured { name, cleanup } => (name, cleanup),
        };
        let mut listener = callback(Hook::Name(name))?;
        listener.cleanup = cleanup;
        if !registry.add_session_hooks(listener, &logger) {
            return Err(Error::failed("listener could not start"));
        }
    }
    for name in c.application_hooks {
        registry.add_stream_hooks(ApplicationFactory(callback(Hook::Configured {
            name,
            scoped: true,
        })?));
    }
    for hook in c.input_hooks {
        registry.add_stream_hooks(callback(hook)?);
    }
    #[cfg(any(target_os = "linux", windows))]
    if c.require_session_hooks && c.graph.is_none() {
        return Err(Error::invalid("a session graph is required"));
    }
    for hook in c.media_hooks {
        media::register(&mut registry, callback(hook)?)
    }
    #[cfg(any(target_os = "linux", windows))]
    let graph = if let Some(owner) = &inherited {
        owner.graph.clone()
    } else if let Some(bound) = shared::<crate::broker::Graph>() {
        if c.graph.is_some() || c.monitor || c.require_session_hooks {
            return Err(Error::invalid(
                "a sealed session graph cannot be replaced or reconfigured",
            ));
        }
        let graph = bound.session_hooks()?;
        registry
            .attach_graph(graph.clone(), &logger)
            .map_err(Error::failed)?;
        Some(graph)
    } else if let Some(path) = c.graph {
        use std::{num::NonZeroUsize, sync::Arc};
        use streaming_host_plugins::{
            services::{MemoryAuditRecorder, NetworkHost, StderrEmergencyLog},
            session_config,
        };
        if !path.is_absolute() {
            return Err(Error::invalid("trusted absolute graph path required"));
        }
        let network = NetworkHost::new(
            Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(1024).unwrap())),
            Arc::new(StderrEmergencyLog),
        );
        let mut graph =
            session_config::load(&path, manager.clone(), network).map_err(Error::failed)?;
        if c.monitor {
            registry
                .register_monitor(&mut graph)
                .map_err(Error::failed)?;
        }
        if c.require_session_hooks {
            let listener = streaming_host_plugins::extensions::SessionPlugins::new(graph)
                .map_err(Error::failed)?;
            if !registry.add_session_hooks(listener, &logger) {
                return Err(Error::failed("graph listener could not start"));
            }
            None
        } else {
            let graph = Arc::new(graph);
            registry
                .attach_graph(graph.clone(), &logger)
                .map_err(Error::failed)?;
            Some(graph)
        }
    } else {
        if c.monitor {
            registry.enable_monitor();
        }
        None
    };
    Ok(Box::new(Host {
        application: None,
        registry,
        logger,
        current: None,
        paused: None,
        peer: peer.clone(),
        stages: stage::Stages::new(manager, peer),
        #[cfg(target_os = "linux")]
        observers: None,
        #[cfg(any(target_os = "linux", windows))]
        graph,
    }))
}

impl Host {
    fn current(&mut self) -> Result<&mut Attempt> {
        self.current
            .as_mut()
            .ok_or_else(|| Error::invalid("no active generation"))
    }
    fn begin(&mut self, request: Begin) -> Result<Vec<u8>> {
        let info = request.stream;
        if self.current.is_some() {
            return Err(Error::invalid(
                "finish current generation before beginning another",
            ));
        }
        if let Some(paused) = &self.paused
            && (!info.resuming || paused.session_id() != Some(info.session_id))
        {
            return Err(Error::invalid(
                "resume the retained session or release it first",
            ));
        }
        let registry = self.registry.clone();
        #[cfg(any(target_os = "linux", windows))]
        let registry = if request.secondary {
            let mut secondary = registry;
            secondary.disable_monitor();
            secondary
        } else {
            registry
        };
        let (bindings, watch) = registry.begin(
            info,
            Instant::now() + Duration::from_millis(request.remaining_ms.into()),
        );
        let result = json(
            object!({"session_id":watch.session_id(),"plan":bindings.plan(),"prefer_encoder":bindings.prefer_encoder()}),
        )?;
        self.current = Some(Attempt {
            providers: Providers::new(bindings, self.logger.clone(), self.peer.clone(), None),
            watch,
        });
        Ok(result)
    }
}
impl Endpoint for Host {
    fn share(&self, name: &str) -> Result<Shared> {
        match name {
            "registry" => Ok(Shared::new(Registry {
                registry: self.registry.clone(),
                logger: self.logger.clone(),
                #[cfg(any(target_os = "linux", windows))]
                graph: self.graph.clone(),
            })),
            "bindings" => Ok(Shared::new(Bound {
                bindings: self
                    .current
                    .as_ref()
                    .ok_or_else(|| Error::invalid("no active generation"))?
                    .providers
                    .bindings
                    .clone(),
                logger: self.logger.clone(),
            })),
            _ => Err(Error::unsupported()),
        }
    }

    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "is_empty" => return json(self.registry.is_empty()),
            "begin" => return self.begin(parse(input)?),
            "info" | "plan" | "input" | "feedback" | "audio" | "encoder" | "capture" => {
                return self.current()?.providers.call(method, input);
            }
            "activate" => self.current()?.watch.activate(),
            "connected" => {
                self.current()?.watch.connected();
                if let Some(mut retained) = self.paused.take() {
                    retained.reattach()
                }
            }
            "pause" => {
                if self.paused.is_some() {
                    return Err(Error::invalid("already retaining a session"));
                }
                self.current()?.watch.pause();
                let watch = std::mem::take(&mut self.current()?.watch);
                if watch.session_id().is_some() {
                    self.paused = Some(watch)
                } else {
                    self.application = None;
                }
                self.current = None;
            }
            "finish" => {
                if self.paused.is_none() {
                    self.application = None;
                }
                self.current = None;
            }
            "release" => {
                self.application = None;
                self.current = None;
                self.paused = None;
            }
            "application" => {
                let phases: Vec<ApplicationPhase> = parse(input)?;
                if self.application.is_none() {
                    let logger = self.logger.clone();
                    self.application = Some(Application::new(
                        &self.current()?.providers.bindings,
                        logger,
                    ));
                }
                if let Some(application) = &mut self.application {
                    application.report(phases);
                }
            }
            #[cfg(any(target_os = "linux", windows))]
            "monitor" => return json(self.registry.monitor().map(|m| m.snapshot())),
            #[cfg(target_os = "linux")]
            method if method.starts_with("observers.") => return self.observe(method, input),
            _ => return self.stages.call(method, input),
        }
        json(())
    }
}
