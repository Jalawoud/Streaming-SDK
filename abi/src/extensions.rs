//! Host-owned graph, session watches and settings-backed, per-instance stages.
use crate::common::*;
use host::{
    lifecycle::{ProviderContext, ProviderScope},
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
mod stage;
#[cfg(test)]
mod tests;

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Config {
    database: Option<PathBuf>,
    #[cfg(any(target_os = "linux", windows))]
    graph: Option<PathBuf>,
    #[cfg(any(target_os = "linux", windows))]
    monitor: bool,
    listeners: Vec<String>,
    input_hooks: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Begin {
    stream: StreamInfo,
    remaining_ms: u32,
}
struct Attempt {
    bindings: Bindings,
    input: InputHooks,
    feedback: FeedbackHooks,
    scope: ProviderScope,
    watch: Watch,
}
impl Drop for Attempt {
    fn drop(&mut self) {
        self.scope.finish();
    }
}

struct Host {
    current: Option<Attempt>,
    paused: Option<Watch>,
    registry: Extensions,
    stages: stage::Stages,
    #[cfg(target_os = "linux")]
    observers: Option<streaming_host_plugins::observers::CaptureObservers>,
    #[cfg(any(target_os = "linux", windows))]
    _graph: Option<std::sync::Arc<streaming_host_plugins::interfaces::SessionInterfaces>>,
}

struct Callback {
    name: String,
    peer: Peer,
}
impl Callback {
    fn call<T: serde::de::DeserializeOwned>(
        &self,
        op: &str,
        data: impl serde::Serialize,
        decision: &mut Decision,
    ) -> ProviderResult<T> {
        let bytes = self
            .peer
            .invoke(&format!("extensions.{op}/{}", self.name), &json(data)?)?;
        let reply: Completion<std::result::Result<T, ()>> = parse(&bytes)?;
        *decision = reply.decision;
        reply.result.map_err(|_| "extension callback failed".into())
    }
}
impl SessionHooks for Callback {
    fn prepare(
        &mut self,
        info: &StreamInfo,
        _: &ProviderContext,
        d: &mut Decision,
    ) -> ProviderResult<StreamPlan> {
        self.call("prepare", info, d)
    }
    fn event(
        &mut self,
        event: &SessionEvent,
        _: &ProviderContext,
        d: &mut Decision,
    ) -> ProviderResult<()> {
        self.call("event", event, d)
    }
}

impl StreamHooks for Callback {
    fn input(
        &self,
        _: &StreamInfo,
        _: &ProviderContext,
        input: &mut InputHooks,
        feedback: &mut FeedbackHooks,
    ) {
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

fn logger() -> Logger {
    Logger::stderr("streaming.extensions")
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let c: Config = parse(config)?;
    let manager = if let Some(path) = c.database {
        if !path.is_absolute() {
            return Err(Error::invalid("trusted absolute database path required"));
        }
        Manager::open(&path).map_err(Error::failed)?
    } else {
        Manager::new(Database::in_memory().map_err(Error::failed)?)
    };
    let mut registry = Extensions::default();
    let callback = |name: String| -> Result<Callback> {
        if !host::launch::identifier(&name) {
            return Err(Error::invalid("invalid extension name"));
        }
        Ok(Callback {
            name,
            peer: peer
                .clone()
                .ok_or_else(|| Error::invalid("missing extension peer"))?,
        })
    };
    if c.listeners.len() > 32 || c.input_hooks.len() > 32 {
        return Err(Error::invalid("too many extension groups"));
    }
    for name in c.listeners {
        if !registry.add_session_hooks(callback(name)?, &logger()) {
            return Err(Error::failed("listener could not start"));
        }
    }
    for name in c.input_hooks {
        registry.add_stream_hooks(callback(name)?);
    }
    #[cfg(any(target_os = "linux", windows))]
    let graph = if let Some(path) = c.graph {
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
        let graph = Arc::new(graph);
        registry
            .attach_graph(graph.clone(), &logger())
            .map_err(Error::failed)?;
        Some(graph)
    } else {
        if c.monitor {
            registry.enable_monitor();
        }
        None
    };
    Ok(Box::new(Host {
        registry,
        current: None,
        paused: None,
        stages: stage::Stages::new(manager, peer),
        #[cfg(target_os = "linux")]
        observers: None,
        #[cfg(any(target_os = "linux", windows))]
        _graph: graph,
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
        let (bindings, watch) = self.registry.begin(
            info,
            Instant::now() + Duration::from_millis(request.remaining_ms.into()),
        );
        let scope = ProviderScope::new(logger());
        let (input, feedback) = bindings.input(&scope.context());
        scope.started();
        let result = json(
            object!({"session_id":watch.session_id(),"plan":bindings.plan(),"prefer_encoder":bindings.prefer_encoder()}),
        )?;
        self.current = Some(Attempt {
            bindings,
            watch,
            input,
            feedback,
            scope,
        });
        Ok(result)
    }
}
impl Endpoint for Host {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "is_empty" => return json(self.registry.is_empty()),
            "begin" => return self.begin(parse(input)?),
            "info" => return json(self.current()?.bindings.info()),
            "plan" => return json(self.current()?.bindings.plan()),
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
                }
                self.current = None;
            }
            "finish" => self.current = None,
            "release" => {
                self.current = None;
                self.paused = None;
            }
            "application" => {
                let phases: Vec<ApplicationPhase> = parse(input)?;
                let a = self.current()?;
                let mut notify = a.bindings.application(&a.scope.context());
                for phase in phases {
                    notify(phase)
                }
            }
            "input" => {
                let event: InputEvent = parse(input)?;
                let mut out = None;
                let mut decision = Decision::default();
                self.current()?
                    .input
                    .run(
                        event,
                        &mut decision,
                        |v| v.is_ok(),
                        |event, d| {
                            out = Some(event);
                            d.fulfill(Ok(()))
                        },
                    )
                    .map_err(Error::failed)?;
                decision.check_result(true).map_err(Error::failed)?;
                return json(out);
            }
            "feedback" => {
                let mut data: Vec<GamepadFeedback> = parse(input)?;
                let mut decision = Decision::default();
                let out = self
                    .current()?
                    .feedback
                    .run(
                        (),
                        &mut decision,
                        |v| v.is_ok(),
                        |(), d| d.fulfill(Ok(std::mem::take(&mut data))),
                    )
                    .map_err(Error::failed)?;
                decision.check_result(true).map_err(Error::failed)?;
                return json(out);
            }
            #[cfg(any(target_os = "linux", windows))]
            "monitor" => return json(self.registry.monitor().map(|m| m.snapshot())),
            #[cfg(target_os = "linux")]
            "observers.load" => {
                let path: PathBuf = parse(input)?;
                if !path.is_absolute() {
                    return Err(Error::invalid("trusted absolute observer path required"));
                }
                let observers =
                    streaming_host_plugins::observers::CaptureObservers::load_with_settings(
                        &path,
                        logger(),
                        &self.stages.manager,
                    );
                let count = observers.len();
                self.observers = Some(observers);
                return json(count);
            }
            #[cfg(target_os = "linux")]
            "observers.observe" => {
                let observers = self
                    .observers
                    .as_mut()
                    .ok_or_else(|| Error::invalid("load observers first"))?;
                observers.observe(&parse(input)?);
                return json(observers.len());
            }
            #[cfg(target_os = "linux")]
            "observers.close" => self.observers = None,
            _ => return self.stages.call(method, input),
        }
        json(())
    }
}
