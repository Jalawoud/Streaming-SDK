//! Host-bound diagnostics, provider lifetime and declaration inspection.
use crate::common::*;
use host::{
    lifecycle::{
        CleanupFailure, Helper, LifecycleState, ProviderScope, ProviderStop, ResourceReuse,
    },
    logging::{self, Diagnostic, Logger, Warning},
    outcome::{self, Completion, Decision, Disposition},
    privileges::{
        EffectiveGrants, FileAction, NativeApproval, NetworkTransport, Operation, Request,
    },
    trace::Trace,
};
use serde::Deserialize;
use serde_json::json;
use std::{collections::HashMap, io, num::NonZeroUsize, time::Duration};

mod declarations;
mod lifetime;
mod recorder;
mod sink;
#[cfg(test)]
mod tests;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    owner: Option<String>,
    worker_logger: bool,
    sink: sink::Sink,
    recorder_capacity: Option<usize>,
}

fn label(s: &str) -> Result<()> {
    if s.is_empty()
        || s.len() > 128
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(Error::invalid("expected a bounded diagnostic identifier"));
    }
    Ok(())
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let config: Config = parse(config)?;
    let owner = config.owner.as_deref().unwrap_or("native");
    label(owner)?;
    let recorder = config
        .recorder_capacity
        .map(recorder::Reader::acquire)
        .transpose()?;
    let mut logger = config.sink.logger(owner, peer.clone());
    if config.worker_logger {
        logger = logging::worker_logger(&logger);
    }
    let scope = ProviderScope::new(logger.clone());
    Ok(Box::new(Diagnostics {
        stop: scope.stop_handle(),
        needs_sink: config.sink.requires_peer(),
        pins: lifetime::Pins::default(),
        scope: Some(scope),
        helpers: HashMap::new(),
        logger,
        peer,
        trace: Trace::bind(owner),
        recorder,
    }))
}

struct Diagnostics {
    needs_sink: bool,
    pins: lifetime::Pins,
    scope: Option<ProviderScope>,
    stop: ProviderStop,
    helpers: HashMap<String, Helper<Vec<u8>>>,
    logger: Logger,
    peer: Option<Peer>,
    trace: Trace,
    recorder: Option<recorder::Reader>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Check {
    decision: Decision,
    expected: Option<Disposition>,
    success: Option<bool>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Forward {
    wrapper: Decision,
    downstream: Decision,
    same_result: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Work {
    name: String,
    capacity: NonZeroUsize,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    reason: String,
    audit_id: Option<u64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Action {
    operation: String,
    budget_ns: u64,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Reuse {
    Shared(String),
    AfterRelease(String),
    Independent,
}

fn stage_name(input: &[u8]) -> Result<String> {
    let name: String = parse(input)?;
    label(&name)?;
    if name.len() > 64 {
        return Err(Error::invalid("stage too long"));
    }
    Ok(name)
}

fn mark(input: &[u8]) -> Result<Vec<u8>> {
    host::trace::stage_owned(&stage_name(input)?);
    json(())
}

impl Diagnostics {
    fn peer(&self) -> Result<Peer> {
        self.peer
            .clone()
            .ok_or_else(|| Error::invalid("operation requires a peer"))
    }

    fn scope(&self) -> Result<&ProviderScope> {
        self.scope
            .as_ref()
            .ok_or_else(|| Error::failed("provider has finished"))
    }

    fn state(&self) -> Result<Vec<u8>> {
        json(match self.stop.state() {
            LifecycleState::Preparing => "preparing",
            LifecycleState::Running => "running",
            LifecycleState::Retiring => "retiring",
            LifecycleState::Finished => "finished",
        })
    }

    fn check(&self, spec: Check) -> Result<Vec<u8>> {
        let decision = spec.decision;
        let checked = decision
            .check(spec.expected)
            .and_then(|_| match spec.success {
                Some(ok) => decision.check_result(ok),
                None => Ok(()),
            });
        if let Err(cause) = checked {
            outcome::report_violation(
                &self.logger,
                "outcome.check",
                cause,
                "The result is unconfirmed.",
            );
            return Err(Error::invalid(cause));
        }
        json(decision)
    }

    fn spawn(&mut self, spec: Work) -> Result<()> {
        label(&spec.name)?;
        if spec.capacity.get() > 1024
            || self.helpers.len() >= 16
            || self.helpers.contains_key(&spec.name)
        {
            return Err(Error::invalid(
                "invalid helper capacity, count or duplicate name",
            ));
        }
        let peer = self.peer()?;
        let method = format!("diagnostics.work.{}", spec.name);
        let logger = self.logger.clone();
        let helper =
            self.scope()?
                .context()
                .spawn_helper(spec.capacity, move |job: Vec<u8>, token| {
                    if token.is_cancelled() {
                        return;
                    }
                    let response = peer.invoke_scoped(&method, &job, |name, _| match name {
                        "lifecycle.cancelled" => json(token.is_cancelled()),
                        _ => Err(Error::unsupported()),
                    });
                    if response.is_err() {
                        let _ = logger.log_warning(
                            "Provider helper callback failed",
                            "The helper returned an error",
                            "The job is discarded.",
                        );
                    }
                })?;
        self.helpers.insert(spec.name, helper);
        Ok(())
    }

    fn trace_action(&self, input: &[u8]) -> Result<Vec<u8>> {
        let Action {
            operation,
            budget_ns,
        } = parse(input)?;
        label(&operation)?;
        let peer = self.peer()?;
        let activity = self
            .trace
            .action(&operation, Duration::from_nanos(budget_ns));
        let result = {
            let entered = activity.enter();
            host::trace::stage("callback.enter");
            let value =
                peer.invoke_scoped("diagnostics.action", input, |method, args| match method {
                    "trace.mark" => mark(args),
                    "trace.outcome" => json(recorder::outcome_name(entered.outcome())),
                    _ => Err(Error::unsupported()),
                });
            host::trace::stage("callback.exit");
            value
        };
        activity.result(&result);
        result
    }
}

impl Endpoint for Diagnostics {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "log" | "log.forward" | "log.warning" | "log.message" | "lifecycle.log" => {
                return self.emit(method, input);
            }
            "outcome.fulfill" => {
                let value: serde_json::Value = parse(input)?;
                return json(Completion::run(|decision| decision.fulfill(value)));
            }
            "outcome.report_violation" => {
                let (operation, cause, effect): (String, String, String) = parse(input)?;
                label(&operation)?;
                let warning = Warning::new(
                    "Plugin operation outcome violated its contract",
                    &cause,
                    &effect,
                )
                .for_operation(&operation, logging::FailureAction::Degrade);
                Decision::with_explanation(warning)
                    .validate()
                    .map_err(Error::invalid)?;
                outcome::report_violation(&self.logger, &operation, &cause, &effect);
            }
            "outcome.fulfilled" => return json(Decision::fulfilled()),
            "outcome.explain" | "outcome.carry" => {
                let warning: Warning = parse(input)?;
                let decision = Decision::with_explanation(warning.clone());
                decision.validate().map_err(Error::invalid)?;
                return if method == "outcome.explain" {
                    json(Decision::explained(&self.logger, warning))
                } else {
                    json(decision)
                };
            }
            "outcome.check" => return self.check(parse(input)?),
            "outcome.forward" => {
                let Forward {
                    mut wrapper,
                    downstream,
                    same_result,
                } = parse(input)?;
                let inherited = wrapper.forward(downstream, same_result);
                return json(json!({"inherited":inherited,"decision":wrapper}));
            }
            "lifecycle.state" => return self.state(),
            "lifecycle.started" => {
                self.scope()?.started();
                return self.state();
            }
            "lifecycle.cancel" => {
                self.stop.cancel();
                return self.state();
            }
            "lifecycle.cancelled" => {
                return json(
                    self.scope
                        .as_ref()
                        .is_none_or(|s| s.context().cancellation().is_cancelled()),
                );
            }
            "lifecycle.finish" => return self.finish(None),
            "lifecycle.finish_with" => return self.finish(Some(input)),
            "lifecycle.reserve" => self
                .scope()?
                .context()
                .reserve(parse::<Reuse>(input)?.checked()?)
                .map_err(Error::failed)?,
            "lifecycle.defer" => self.scope()?.context().defer_cleanup(self.cleanup(input)?),
            "lifecycle.claim"
            | "lifecycle.confirm_release"
            | "lifecycle.pin_owner"
            | "lifecycle.drop_owner"
            | "lifecycle.warn"
            | "lifecycle.warn_within" => return self.lifetime(method, input),
            "lifecycle.helper" => self.spawn(parse(input)?)?,
            m if m.starts_with("lifecycle.send.") => {
                let name = &m["lifecycle.send.".len()..];
                let helper = self
                    .helpers
                    .get(name)
                    .ok_or_else(|| Error::invalid("unknown helper"))?;
                helper.try_send(input.to_vec()).map_err(Error::failed)?;
            }
            "trace.enabled" => return json(self.trace.enabled()),
            "trace.action" => return self.trace_action(input),
            "trace.mark" => return mark(input),
            "trace.stage" => self.trace.worker_stage(Some(stage_name(input)?), 0),
            "trace.read" => {
                return self
                    .recorder
                    .as_ref()
                    .ok_or_else(|| Error::failed("no trace reader"))?
                    .read();
            }
            m if m.starts_with("privileges.") => {
                return privileges(&m["privileges.".len()..], input);
            }
            _ => return Err(Error::unsupported()),
        }
        json(())
    }
}

fn privileges(method: &str, input: &[u8]) -> Result<Vec<u8>> {
    match method {
        "validate" => {
            let request: Request = parse(input)?;
            request.validate().map_err(Error::invalid)?;
            json(request)
        }
        "with_private_storage" => json(
            parse::<Request>(input)?
                .with_private_storage()
                .map_err(Error::invalid)?,
        ),
        "private_storage" => json(Operation::private_storage()),
        "network" => {
            let (transport, name): (NetworkTransport, &str) = parse(input)?;
            json(transport.operation(name).map_err(Error::invalid)?)
        }
        "file" => {
            let (action, name): (&str, &str) = parse(input)?;
            let action = match action {
                "read" => FileAction::Read,
                "write" => FileAction::Write,
                _ => return Err(Error::invalid("unknown file action")),
            };
            json(action.operation(name).map_err(Error::invalid)?)
        }
        "snapshot" => json(parse::<EffectiveGrants>(input)?),
        "native" => json(parse::<NativeApproval>(input)?),
        "allows" => {
            let (snapshot, op): (EffectiveGrants, Operation) = parse(input)?;
            json(snapshot.allows(&op.interface, op.major, &op.operation))
        }
        "native_allows" => {
            let (snapshot, op): (NativeApproval, Operation) = parse(input)?;
            json(snapshot.allows(&op.interface, op.major, &op.operation))
        }
        "parse_file" | "parse_network" | "is_private_storage" | "method" | "hook" | "read"
        | "publish" => declarations::declaration(method, input),
        "worker_startup" => json(EffectiveGrants::from_env().map_err(Error::failed)?),
        "native_startup" => json(NativeApproval::from_env().map_err(Error::failed)?),
        _ => Err(Error::unsupported()),
    }
}
