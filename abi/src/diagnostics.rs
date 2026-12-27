//! Host-bound diagnostics, provider lifetime and declaration inspection.
use crate::common::*;
use host::{
    lifecycle::{
        CleanupFailure, Helper, LifecycleState, ProviderScope, ProviderStop, ResourceReuse,
    },
    logging::{self, Diagnostic, Logger, Warning},
    outcome::{self, Decision, Disposition},
    privileges::{
        EffectiveGrants, FileAction, NativeApproval, NetworkTransport, Operation, Request,
    },
    trace::Trace,
};
use serde::Deserialize;
use serde_json::json;
use std::{collections::HashMap, io, num::NonZeroUsize, time::Duration};

mod recorder;
#[cfg(test)]
mod tests;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    owner: Option<String>,
    worker_logger: bool,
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
    let sink = peer.clone();
    let mut logger = Logger::with_diagnostics(move |event| {
        let target = sink
            .as_ref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "no diagnostic sink"))?;
        target
            .invoke("diagnostics.record", &serde_json::to_vec(event)?)
            .map_err(|_| io::Error::other("diagnostic delivery failed"))?;
        Ok(())
    })
    .with_owner(owner);
    if config.worker_logger {
        logger = logging::worker_logger(&logger);
    }
    let scope = ProviderScope::new(logger.clone());
    Ok(Box::new(Diagnostics {
        stop: scope.stop_handle(),
        scope: Some(scope),
        helpers: HashMap::new(),
        logger,
        peer,
        trace: Trace::bind(owner),
        recorder,
    }))
}

struct Diagnostics {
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

    fn defer(&self, input: &[u8]) -> Result<()> {
        let peer = self.peer()?;
        let name: String = parse(input)?;
        label(&name)?;
        let message = json(name)?;
        self.scope()?.context().defer_cleanup(move || {
            let reply = peer
                .invoke("diagnostics.cleanup", &message)
                .map_err(|_| CleanupFailure::new("Cleanup callback failed"))?;
            let failure: Option<Release> = parse(&reply)
                .map_err(|_| CleanupFailure::new("Cleanup callback returned a malformed result"))?;
            if let Some(Release { reason, audit_id }) = failure {
                let mut failure = CleanupFailure::new(reason);
                if let Some(id) = audit_id {
                    failure = failure.with_audit_id(id);
                }
                return Err(failure);
            }
            Ok(())
        });
        Ok(())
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
                    if !token.is_cancelled() && peer.invoke(&method, &job).is_err() {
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
            let _entered = activity.enter();
            activity.mark("callback.enter");
            let value = peer.invoke("diagnostics.action", input);
            activity.mark("callback.exit");
            value
        };
        activity.result(&result);
        result
    }
}

impl Endpoint for Diagnostics {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "log" => {
                self.peer()?;
                let result = match parse(input)? {
                    Diagnostic::Log(record) => self.logger.record_log(record),
                    Diagnostic::Failure(failure) => self.logger.record(failure),
                    Diagnostic::Warning(warning) => self.logger.record_warning(warning),
                };
                result.map_err(|e| {
                    if e.kind() == io::ErrorKind::InvalidInput {
                        Error::invalid(e)
                    } else {
                        Error::failed(e)
                    }
                })?;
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
            "lifecycle.finish" => {
                drop(self.scope.take());
                self.helpers.clear();
                return self.state();
            }
            "lifecycle.reserve" => {
                let reuse = match parse(input)? {
                    Reuse::Independent => ResourceReuse::Independent,
                    Reuse::Shared(key) => {
                        label(&key)?;
                        ResourceReuse::Shared(key)
                    }
                    Reuse::AfterRelease(key) => {
                        label(&key)?;
                        ResourceReuse::AfterRelease(key)
                    }
                };
                self.scope()?
                    .context()
                    .reserve(reuse)
                    .map_err(Error::failed)?;
            }
            "lifecycle.defer" => self.defer(input)?,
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
            "trace.stage" => {
                let name: String = parse(input)?;
                label(&name)?;
                if name.len() > 64 {
                    return Err(Error::invalid("stage too long"));
                }
                self.trace.worker_stage(Some(name), 0);
            }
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
        "worker_startup" => json(EffectiveGrants::from_env().map_err(Error::failed)?),
        "native_startup" => json(NativeApproval::from_env().map_err(Error::failed)?),
        _ => Err(Error::unsupported()),
    }
}
