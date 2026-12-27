//! Versioned broker calls, dynamic worker providers, and single-use layers.
use crate::common::*;
use host::{
    interfaces::{
        DeferredId, Descriptor, InterfaceError, MethodRef, Requirement, Services,
        extensions::{Cursor, HookRef, TopicRef},
        worker::{self, Router},
    },
    logging::{FailureAction, Logger, Warning},
    outcome::{Completion, Decision},
    state::worker::WorkerState,
};
use serde::Deserialize;
use serde_json::{Value, json as object};

mod control;
mod observer;
mod raw;
mod transport;
mod typed;
type Reply<T> = std::result::Result<T, InterfaceError>;
type Report = Completion<Reply<Value>>;

#[derive(Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum Channel {
    #[default]
    Private,
    Stdio,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    channel: Channel,
    transport: Option<transport::Config>,
    #[serde(default)]
    lifecycle: bool,
}
struct Interfaces {
    lifecycle: bool,
    channel: Channel,
    peer: Option<Peer>,
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let Config {
        channel,
        transport,
        lifecycle,
    } = parse(config)?;
    if let Some(config) = transport {
        if matches!(channel, Channel::Stdio) {
            return Err(Error::invalid("conflicting transport and stdio"));
        }
        return transport::open(
            config,
            peer.ok_or_else(|| Error::invalid("missing trusted host callback"))?,
        );
    }
    Ok(Box::new(Interfaces {
        channel,
        peer,
        lifecycle,
    }))
}

impl Endpoint for Interfaces {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "worker.encode"
            | "worker.decode"
            | "scope.current"
            | "scope.run"
            | "provider.dispatch"
            | "provider.dispatch_exact"
            | "hook.method"
            | "hook.value"
            | "requirement.validate"
            | "method.validate"
            | "error.reason" => control::local(self.peer.as_ref(), method, input),
            "descriptor.validate" => {
                let d: Descriptor = parse(input)?;
                d.validate().map_err(Error::invalid)?;
                json(d)
            }
            "provider.serve_raw" | "layer.serve_raw" | "provider.serve" | "layer.serve"
            | "layer.serve_method" | "observer.serve" => {
                if matches!(self.channel, Channel::Stdio) {
                    return Err(Error::invalid(
                        "stdio cannot serve and invoke on the same channel",
                    ));
                }
                let peer = self
                    .peer
                    .as_ref()
                    .ok_or_else(|| Error::invalid("missing worker callback"))?;
                if method == "observer.serve" {
                    return observer::serve(peer, self.lifecycle);
                }
                let d: Descriptor = parse(input)?;
                d.validate().map_err(Error::invalid)?;
                if method == "layer.serve_method" {
                    typed::serve(d, peer, self.lifecycle)?;
                } else if method == "provider.serve_raw" {
                    raw::serve(d, peer, self.lifecycle)?;
                } else if method == "provider.serve" {
                    let routes = router(&d, peer)?;
                    if self.lifecycle {
                        routes.publish_with_context(|context| initialize(context, peer))?;
                    } else {
                        routes.publish()?;
                    }
                } else {
                    let operations = d.operations.clone();
                    let lifecycle = self.lifecycle;
                    worker::layer::wrap_with_context(d, move |context| {
                        if lifecycle {
                            initialize(&context, peer)?;
                        }
                        Ok(
                            move |request: worker::Invocation,
                                  next: host::hooks::Next<'_, String, Reply<String>>,
                                  decision: &mut Decision| {
                                layer(
                                    &context,
                                    peer,
                                    (&operations, method == "layer.serve_raw"),
                                    request,
                                    |payload| next.call(payload),
                                    decision,
                                )
                            },
                        )
                    })?;
                }
                json(())
            }
            _ => match self.channel {
                Channel::Stdio => request(&WorkerState::stdio(), method, input),
                Channel::Private => {
                    #[cfg(any(target_os = "linux", windows))]
                    {
                        let service = host::state::worker::private()
                            .map_err(|_| Error::failed("private worker service unavailable"))?;
                        request(service, method, input)
                    }
                    #[cfg(not(any(target_os = "linux", windows)))]
                    Err(Error::unsupported())
                }
            },
        }
    }
}

// Register before initialization so a partial setup also gets cleanup.
fn initialize(context: &host::lifecycle::ProviderContext, peer: &Peer) -> std::io::Result<()> {
    let owner = peer.clone();
    context.defer_cleanup(move || {
        owner
            .invoke("worker.cleanup", b"null")
            .map(|_| ())
            .map_err(|_| {
                host::lifecycle::CleanupFailure::new("Interface worker cleanup callback failed")
            })
    });
    crate::state::context::run_named(peer, "worker.initialize", b"null", context)
        .map(|_| ())
        .map_err(|_| std::io::Error::other("interface worker initialization failed"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    interface: Requirement,
    operation: String,
    #[serde(default)]
    input: Value,
    id: Option<DeferredId>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Named {
    name: String,
    #[serde(default)]
    input: Value,
    #[serde(default)]
    after: u64,
}

pub(super) fn request(service: &dyn Services, method: &str, input: &[u8]) -> Result<Vec<u8>> {
    match method {
        "invoke_raw" | "invoke_reported_raw" | "defer_raw" | "run_deferred_raw" => {
            let call: Call = parse(input)?;
            let r = &call.interface;
            let op = &call.operation;
            if method == "run_deferred_raw" {
                r.validate_call(op, "").map_err(Error::invalid)?;
                return json(
                    service.run_deferred(
                        r,
                        op,
                        call.id
                            .ok_or_else(|| Error::invalid("missing deferred id"))?,
                    ),
                );
            }
            let payload = call
                .input
                .as_str()
                .ok_or_else(|| Error::invalid("expected serialized payload string"))?;
            r.validate_call(op, payload).map_err(Error::invalid)?;
            match method {
                "invoke_raw" => json(service.invoke(r, op, payload)),
                "invoke_reported_raw" => json(service.invoke_reported(r, op, payload)),
                _ => json(service.defer(r, op, payload)),
            }
        }
        "catalog.discover" => {
            let limit: usize = parse(input)?;
            if limit == 0 {
                return Err(Error::invalid("expected a positive discovery limit"));
            }
            let mut entries = Vec::new();
            for entry in host::interfaces::catalog::discover(service).take(limit) {
                let stop = entry.is_err();
                entries.push(entry);
                if stop {
                    break;
                }
            }
            json(entries)
        }
        "catalog.list" => json(host::interfaces::catalog::LIST.call(service, &parse(input)?)),
        "resolve" => {
            let req: Requirement = parse(input)?;
            req.validate().map_err(Error::invalid)?;
            json(service.resolve(&req))
        }
        "available" | "call" | "call_reported" | "defer" | "run_deferred" => {
            let call: Call = parse(input)?;
            let r = call.interface;
            let op = MethodRef::<Value, Value>::new(&r.id, r.major, r.min_minor, &call.operation);
            match method {
                "available" => json(op.available(service)),
                "call" => json(op.call(service, &call.input)),
                "call_reported" => json(op.call_reported(service, &call.input)),
                "defer" => json(op.defer(service, &call.input)),
                _ => json(
                    op.run_deferred(
                        service,
                        call.id
                            .ok_or_else(|| Error::invalid("missing deferred id"))?,
                    ),
                ),
            }
        }
        "hook.available" | "hook.broadcast" | "hook.chain" | "topic.publish" | "topic.latest"
        | "topic.next" => {
            let arg: Named = parse(input)?;
            let hook = HookRef::<Value, Value>::new(&arg.name);
            let topic = TopicRef::<Value>::new(&arg.name);
            if method.starts_with("topic.") && topic.name().is_empty() {
                return Err(Error::invalid("empty topic"));
            }
            match method {
                "hook.available" => json(hook.available(service)),
                "hook.broadcast" => json(hook.broadcast(service, &arg.input)),
                "hook.chain" => json(hook.chain(service, &arg.input)),
                "topic.publish" => json(topic.publish(service, &arg.input)),
                "topic.latest" => json(topic.latest(service)),
                _ => {
                    let mut cursor = Cursor::after(arg.after);
                    let result = topic
                        .next(service, &mut cursor)
                        .map(|d| d.map(|d| object!({"event":d.event,"missed":d.missed})));
                    json(object!({"after":cursor.sequence(),"result":result}))
                }
            }
        }
        _ => Err(Error::unsupported()),
    }
}

pub(super) fn router(d: &Descriptor, peer: &Peer) -> Result<Router<'static>> {
    let mut routes = Router::new(&d.id, d.major, d.minor);
    if let Some(name) = &d.client_crate {
        routes = routes.with_client_crate(name);
    }
    for op in &d.operations {
        let method = MethodRef::<Value, Value>::new(&d.id, d.major, d.minor, op);
        let operation = op.clone();
        let peer = peer.clone();
        routes
            .add_with_context(method, move |caller, input, context, decision| {
                let args = object!({"caller":caller,"operation":operation,"input":input});
                let report = json(&args)
                    .and_then(|input| {
                        crate::state::context::run_named(&peer, "provider.call", &input, context)
                    })
                    .and_then(|bytes| parse(&bytes));
                settle(context.logger(), decision, report)
            })
            .map_err(Error::invalid)?;
    }
    Ok(routes)
}

fn callback<T: serde::de::DeserializeOwned>(peer: &Peer, method: &str, arg: &Value) -> Result<T> {
    parse(&peer.invoke(method, &json(arg)?)?)
}

// Never turn a missing outcome into success or permit an invalid callback to log foreign text.
fn settle(logger: &Logger, decision: &mut Decision, report: Result<Report>) -> Reply<Value> {
    settle_observed(logger, decision, report, None)
}

fn settle_observed<T>(
    logger: &Logger,
    decision: &mut Decision,
    report: Result<Completion<Reply<T>>>,
    observed_success: Option<bool>,
) -> Reply<T> {
    if let Ok(report) = report
        && (report.result.is_ok() || observed_success != Some(true))
        && report
            .decision
            .check_result(observed_success.unwrap_or(report.result.is_ok()))
            .is_ok()
    {
        if let Some(warning) = report.decision.explanation() {
            let _ = logger.record_warning(warning.clone());
        }
        *decision = report.decision;
        return report.result;
    }
    *decision = Decision::explained(
        logger,
        Warning::new(
            "Could not confirm the interface operation",
            "The callback failed or returned an invalid operation decision",
            "The provider may have acted. The host cannot confirm its result.",
        )
        .for_operation("interface.callback", FailureAction::FailOperation),
    );
    Err(InterfaceError::ProviderFailed)
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action<R = Report> {
    Return(R),
    Original,
    Forward(Value),
    Relay,
}

fn worker_callback<T: serde::de::DeserializeOwned>(
    context: &host::lifecycle::ProviderContext,
    peer: &Peer,
    method: &str,
    arg: &Value,
) -> Result<T> {
    parse(&crate::state::context::run_named(
        peer,
        method,
        &json(arg)?,
        context,
    )?)
}

fn layer(
    context: &host::lifecycle::ProviderContext,
    peer: &Peer,
    (operations, raw): (&[String], bool),
    request: worker::Invocation,
    next: impl FnOnce(String) -> Reply<String>,
    decision: &mut Decision,
) -> Reply<String> {
    let logger = context.logger();
    let run = || -> Result<Action<raw::Callback>> {
        if !operations.contains(&request.operation)
            || request.payload.len() > host::interfaces::MAX_PAYLOAD
        {
            return Err(Error::invalid("invalid layer operation"));
        }
        let input: Value = if raw {
            Value::String(request.payload.clone())
        } else {
            request.decode().map_err(Error::invalid)?
        };
        worker_callback(
            context,
            peer,
            if raw {
                "layer.before_raw"
            } else {
                "layer.before"
            },
            &object!({"caller":request.caller,"operation":request.operation,"input":input}),
        )
    };
    let invalid = || Error::invalid("invalid layer callback");
    let fail = |decision: &mut Decision| {
        settle(logger, decision, Err(invalid())).and_then(|v| worker::encode(&v))
    };
    let pack = |v: Value| -> Result<String> {
        if raw {
            raw::payload(v)
        } else {
            worker::encode(&v).map_err(Error::invalid)
        }
    };
    let encode = |decision: &mut Decision, r: raw::Callback| {
        if raw {
            return r.finish(logger, decision);
        }
        if r.observed_success.is_some() {
            return fail(decision);
        }
        let value = settle(logger, decision, Ok(r.report()))?;
        pack(value).or_else(|_| fail(decision))
    };
    let payload = match run() {
        Ok(Action::Original) => request.payload,
        Ok(Action::Forward(v)) => match pack(v) {
            Ok(p) => p,
            Err(_) => return fail(decision),
        },
        Ok(Action::Return(r)) => return encode(decision, r),
        _ => return fail(decision),
    };
    let downstream = next(payload);
    let args = object!({"caller":request.caller,"operation":request.operation,"result":downstream});
    match worker_callback(
        context,
        peer,
        if raw {
            "layer.after_raw"
        } else {
            "layer.after"
        },
        &args,
    ) {
        Ok(Action::Relay) => downstream, // pending + byte-identical output relays the original decision
        Ok(Action::Return(r)) => encode(decision, r),
        _ => fail(decision),
    }
}

#[cfg(test)]
mod tests;
