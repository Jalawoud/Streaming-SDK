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

mod transport;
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
}
struct Interfaces {
    channel: Channel,
    peer: Option<Peer>,
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let Config { channel, transport } = parse(config)?;
    if let Some(config) = transport {
        if matches!(channel, Channel::Stdio) {
            return Err(Error::invalid("conflicting transport and stdio"));
        }
        return transport::open(
            config,
            peer.ok_or_else(|| Error::invalid("missing trusted host callback"))?,
        );
    }
    Ok(Box::new(Interfaces { channel, peer }))
}

impl Endpoint for Interfaces {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "descriptor.validate" => {
                let d: Descriptor = parse(input)?;
                d.validate().map_err(Error::invalid)?;
                json(d)
            }
            "provider.serve" | "layer.serve" => {
                if matches!(self.channel, Channel::Stdio) {
                    return Err(Error::invalid(
                        "stdio cannot serve and invoke on the same channel",
                    ));
                }
                let peer = self
                    .peer
                    .as_ref()
                    .ok_or_else(|| Error::invalid("missing worker callback"))?;
                let d: Descriptor = parse(input)?;
                d.validate().map_err(Error::invalid)?;
                if method == "provider.serve" {
                    router(&d, peer)?.publish()?;
                } else {
                    let logger = host::logging::worker::logger();
                    let operations = d.operations.clone();
                    worker::layer::wrap(d, |request, next, decision| {
                        layer(
                            &logger,
                            peer,
                            &operations,
                            request,
                            |payload| next.call(payload),
                            decision,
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
                let report = callback(&peer, "provider.call", &args);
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
    if let Ok(report) = report
        && report.decision.check_result(report.result.is_ok()).is_ok()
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
enum Action {
    Return(Report),
    Original,
    Forward(Value),
    Relay,
}

fn layer(
    logger: &Logger,
    peer: &Peer,
    operations: &[String],
    request: worker::Invocation,
    next: impl FnOnce(String) -> Reply<String>,
    decision: &mut Decision,
) -> Reply<String> {
    let run = || -> Result<Action> {
        if !operations.contains(&request.operation)
            || request.payload.len() > host::interfaces::MAX_PAYLOAD
        {
            return Err(Error::invalid("invalid layer operation"));
        }
        let input: Value = request.decode().map_err(Error::invalid)?;
        callback(
            peer,
            "layer.before",
            &object!({"caller":request.caller,"operation":request.operation,"input":input}),
        )
    };
    let invalid = || Error::invalid("invalid layer callback");
    let fail = |decision: &mut Decision| {
        settle(logger, decision, Err(invalid())).and_then(|v| worker::encode(&v))
    };
    let encode = |decision: &mut Decision, r: Report| {
        let value = settle(logger, decision, Ok(r))?;
        worker::encode(&value).or_else(|_| fail(decision))
    };
    let payload = match run() {
        Ok(Action::Original) => request.payload,
        Ok(Action::Forward(v)) => match worker::encode(&v) {
            Ok(p) => p,
            Err(_) => return fail(decision),
        },
        Ok(Action::Return(r)) => return encode(decision, r),
        _ => return fail(decision),
    };
    let downstream = next(payload);
    let args = object!({"caller":request.caller,"operation":request.operation,"result":downstream});
    match callback(peer, "layer.after", &args) {
        Ok(Action::Relay) => downstream, // pending + byte-identical output relays the original decision
        Ok(Action::Return(r)) => encode(decision, r),
        _ => fail(decision),
    }
}

#[cfg(test)]
mod tests;
