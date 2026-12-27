//! C-facing adapter for the client protocol worker and standalone listeners.
//! Keep authorization, method decoding, object framing and artwork paging in
//! client::worker so that native and signed implementations use the same rules.
use crate::common::*;
use host::{
    client::{self, Protocol, hooks, worker},
    interfaces::{
        Descriptor, InterfaceError,
        worker::{self as wire, Router},
    },
    lifecycle::ProviderScope,
    logging::{Diagnostic, FailureAction, Logger, Warning},
    outcome::{Completion, Decision, Disposition},
    session::StreamPlan,
    settings::Values,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

mod helpers;
mod local;
mod service;
#[cfg(test)]
mod tests;

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Config {
    manifest: Option<client::Manifest>,
    artwork: Option<BTreeMap<u32, Vec<u8>>>,
    callbacks: Vec<String>,
    listener: Option<ListenerConfig>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListenerConfig {
    interface: String,
    stages: Vec<hooks::Stage>,
}

#[derive(Clone)]
struct Foreign {
    manifest: client::Manifest,
    artwork: std::sync::Arc<BTreeMap<u32, Vec<u8>>>,
    callbacks: BTreeSet<String>,
    peer: Option<Peer>,
}

struct Ordinary;
impl Protocol for Ordinary {
    fn manifest(&self) -> client::Manifest {
        Default::default()
    }
}

fn failed(logger: &Logger, method: &str) -> Decision {
    Decision::explained(
        logger,
        Warning::new(
            "Client extension callback failed",
            "The callback did not return a valid result and matching disposition",
            "The host cannot confirm the operation. It may already have taken effect.",
        )
        .for_operation(method, FailureAction::FailOperation),
    )
}

fn receive<T: DeserializeOwned>(
    peer: &Peer,
    method: &str,
    input: impl Serialize,
    log: &Logger,
) -> Result<Completion<T>> {
    // The peer may emit additional diagnostics only on this invocation's
    // logger. Recording a diagnostic cannot replace returning a decision.
    let bytes = peer.invoke_scoped(method, &json(input)?, |operation, payload| {
        if operation != "diagnostic" {
            return Err(Error::unsupported());
        }
        match parse(payload)? {
            Diagnostic::Failure(f) => log.record(f),
            Diagnostic::Warning(w) => log.record_warning(w),
            Diagnostic::Log(l) => log.record_log(l),
        }?;
        json(())
    })?;
    let reply: Completion<T> = parse(&bytes)?;
    reply.decision.validate().map_err(Error::invalid)?;
    Ok(reply)
}

fn record(logger: &Logger, decision: &Decision) {
    if let Some(warning) = decision.explanation() {
        let _ = logger.record_warning(warning.clone());
    }
}

impl Foreign {
    fn invoke<T: DeserializeOwned>(
        &self,
        method: &str,
        input: impl Serialize,
        logger: &Logger,
        decision: &mut Decision,
        ordinary: impl FnOnce(&mut Decision) -> T,
    ) -> T {
        if !self.callbacks.contains(method) {
            return ordinary(decision);
        }
        if let Some(peer) = &self.peer
            && let Ok(reply) = receive(peer, method, input, logger)
        {
            record(logger, &reply.decision);
            *decision = reply.decision;
            return reply.result;
        }
        *decision = failed(logger, method);
        // Protocol returns T, not Result<T>. dispatch discards this placeholder
        // before it reaches the host, including in the signed worker path.
        ordinary(&mut Decision::default())
    }
}

macro_rules! callbacks {
    ($($name:ident: $input:ty => $output:ty),* $(,)?) => {
        const METHODS: &[&str] = &["action", $(stringify!($name)),*];
        impl Protocol for Foreign {
            fn manifest(&self) -> client::Manifest { self.manifest.clone() }
            fn artwork(&self, id: u32) -> Option<&[u8]> {
                self.artwork.get(&id).map(Vec::as_slice)
            }
            fn action(&self, input: &client::ActionRequest, log: &Logger, d: &mut Decision) -> client::Action {
                // The SDK marks datagrams serde(skip) because they arrive as a
                // compact transport body and are unpacked before the callback.
                #[derive(Serialize)]
                struct Request<'a> {
                    #[serde(flatten)]
                    request: &'a client::ActionRequest,
                    datagrams: Vec<Value>,
                }
                let datagrams = input.datagrams.iter().map(|packet| serde_json::json!({
                    "sequence":packet.sequence,"udp_bytes":packet.udp_bytes,
                    "repair":packet.repair,"keyframe":packet.keyframe,
                    "begin_ns":packet.begin_ns,"end_ns":packet.end_ns,
                })).collect();
                let action = self.invoke("action", Request { request: input, datagrams }, log, d,
                    |d| Ordinary.action(input, log, d));
                if matches!(action, client::Action::Denied | client::Action::Invalid |
                        client::Action::Unavailable | client::Action::Problem { .. })
                    && d.explanation().is_none()
                {
                    *d = failed(log, "action");
                }
                action
            }
            $(
                fn $name(&self, input: &$input, log: &Logger, d: &mut Decision) -> $output {
                    self.invoke(stringify!($name), input, log, d, |d| Ordinary.$name(input, log, d))
                }
            )*
        }
    }
}
callbacks! {
    event: hooks::Event => hooks::Advice,
    interpret: client::Request => client::Profile,
    validate: Values => bool,
    discovery: client::DiscoveryFacts => client::Discovery,
    page: client::Page => Vec<client::Row>,
    menu: client::SessionFacts => client::SessionMenu,
    plan: client::Launch => client::Plan,
    stream: client::StreamUpdate => StreamPlan,
}

impl hooks::Listener for Foreign {
    fn event(&self, event: &hooks::Event, log: &Logger, d: &mut Decision) -> hooks::Advice {
        Protocol::event(self, event, log, d)
    }
}

struct Adapter {
    local: Option<Foreign>,
    descriptor: Descriptor,
    router: Option<Router<'static>>,
    scope: ProviderScope,
    used: bool,
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    // Skip large artwork arrays while identifying the registration type.
    #[derive(Deserialize)]
    struct Kind {
        service: Option<serde::de::IgnoredAny>,
    }
    if parse::<Kind>(config)?.service.is_some() {
        return service::open(
            config,
            peer.ok_or_else(|| Error::invalid("service requires a peer"))?,
        );
    }
    let Config {
        manifest,
        artwork,
        callbacks,
        listener,
    } = parse(config)?;
    let mut selected = BTreeSet::new();
    for method in callbacks {
        if !METHODS.contains(&method.as_str()) || !selected.insert(method) {
            return Err(Error::invalid("unknown or duplicate client callback"));
        }
    }
    if listener.is_some() {
        if manifest.is_some() || artwork.is_some() {
            return Err(Error::invalid("listener cannot declare protocol resources"));
        }
        if selected.iter().any(|name| name != "event") {
            return Err(Error::invalid("standalone listeners implement event only"));
        }
        selected.insert("event".into());
    }
    if !selected.is_empty() && peer.is_none() {
        return Err(Error::invalid("client callback requires a peer"));
    }
    let foreign = Foreign {
        manifest: manifest.unwrap_or_default(),
        artwork: artwork.unwrap_or_default().into(),
        callbacks: selected,
        peer,
    };
    let local = listener.is_none().then(|| foreign.clone());
    let (router, descriptor) = if let Some(listener) = listener {
        // Method requires a static interface string. The router checks it at
        // registration, then dispatches by operation. Advertise the validated
        // owned name on the worker wire without leaking runtime strings.
        let router =
            worker::listener("sdk.listener", &listener.stages, foreign).map_err(Error::invalid)?;
        let mut descriptor = router.descriptor().clone();
        descriptor.id = listener.interface;
        descriptor.validate().map_err(Error::invalid)?;
        (router, descriptor)
    } else {
        let router = worker::router(foreign).map_err(Error::invalid)?;
        let descriptor = router.descriptor().clone();
        (router, descriptor)
    };
    let scope = ProviderScope::new(Logger::stderr("protocol"));
    scope.started();
    Ok(Box::new(Adapter {
        local,
        router: Some(router),
        descriptor,
        scope,
        used: false,
    }))
}

fn dispatch(
    router: &mut Router<'_>,
    request: wire::Invocation,
    decision: &mut Decision,
    context: &host::lifecycle::ProviderContext,
) -> std::result::Result<String, InterfaceError> {
    let result = router.dispatch(request, decision, context);
    if decision.disposition() == Disposition::Changed(FailureAction::FailOperation) {
        return Err(InterfaceError::ProviderFailed);
    }
    if decision.check_result(result.is_ok()).is_err() {
        *decision = failed(context.logger(), "client.dispatch");
        return Err(InterfaceError::ProviderFailed);
    }
    result.map_err(|_| InterfaceError::ProviderFailed)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    caller: String,
    operation: String,
    payload: Value,
}

impl Endpoint for Adapter {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "descriptor" => json(&self.descriptor),
            "run" => {
                let provider = self.local.as_ref().ok_or_else(Error::unsupported)?;
                self.used = true;
                local::run(provider, parse(input)?, self.scope.context().logger())
            }
            "dispatch" => {
                let Request {
                    caller,
                    operation,
                    payload,
                } = parse(input)?;
                let request = wire::Invocation {
                    caller,
                    operation,
                    payload: serde_json::to_string(&payload)?,
                };
                let router = self
                    .router
                    .as_mut()
                    .ok_or_else(|| Error::failed("worker retired"))?;
                self.used = true;
                let reply =
                    Completion::run(|d| dispatch(router, request, d, &self.scope.context()));
                json(Completion {
                    result: match reply.result {
                        Ok(v) => Ok(serde_json::from_str::<Value>(&v)?),
                        Err(e) => Err(e),
                    },
                    decision: reply.decision,
                })
            }
            "publish" => {
                if self.used {
                    return Err(Error::invalid("publish requires a fresh worker"));
                }
                let mut router = self
                    .router
                    .take()
                    .ok_or_else(|| Error::failed("worker retired"))?;
                self.local = None;
                wire::publish_with_context(self.descriptor.clone(), move |ctx| {
                    Ok(move |request, d: &mut Decision| dispatch(&mut router, request, d, &ctx))
                })?;
                json(())
            }
            _ => helpers::call(method, input),
        }
    }
}
