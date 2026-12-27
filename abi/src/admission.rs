//! One trusted host admission authority. Never hand this endpoint to a guest.
use crate::common::*;
use host::{drivers::DriverDependency, logging::Logger, network::Purpose};
use reporting_sdk::{Classification, Condition, ReasonCode};
use serde::Deserialize;
use serde_json::{Value, json as object};
use services::{
    AuditEvent, AuditRecorder, Decision, Enforcement, Evidence, FallbackAssessment,
    FallbackCandidate, FallbackStatus, HostEvidence, ManagedTarget, MemoryAuditRecorder,
    NetworkHost, Origin, RecordError, StderrEmergencyLog, TargetId, TargetKind, drivers,
};
use std::{
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

mod exchange;
#[cfg(test)]
mod tests;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    session: bool,
    component: Option<String>,
    plugin: Option<String>,
    capacity: Option<u16>,
    deadline_ms: Option<u32>,
    publish_audit: bool,
}

fn target(id: TargetId) -> Value {
    object!({"serial":id.serial(),"kind":match id.kind(){TargetKind::Request=>"request",TargetKind::Session=>"session"}})
}

fn decision(d: &Decision) -> Value {
    match d {
        Decision::Continue => object!("continue"),
        Decision::Reject => object!("reject"),
        Decision::Terminate => object!("terminate"),
        Decision::AlreadyEnforced => object!("already_enforced"),
        Decision::NeedsEvidence => object!("needs_evidence"),
        Decision::UseFallback { candidate } => object!({"use_fallback":candidate}),
    }
}

fn action(a: Enforcement) -> Value {
    object!({"target":target(a.target()),"reason":a.reason().as_str(),"audit_id":a.audit_id().get()})
}

fn audit(e: &AuditEvent) -> Value {
    let classification = match e.classification {
        Classification::Critical => "critical",
        Classification::Warning => "warning",
        Classification::SecurityPolicy => "security_policy",
        Classification::Informational => "informational",
    };
    let evidence = match &e.evidence {
        Evidence::ComponentReport => object!("component_report"),
        Evidence::Host(HostEvidence::Observation) => object!("observation"),
        Evidence::Host(HostEvidence::VerifiedSecurityViolation) => {
            object!("verified_security_violation")
        }
        Evidence::Host(HostEvidence::PreparationDeadline { pending, .. }) => {
            object!({"deadline":pending.map(|(r,id)|object!({"reason":r.as_str(),"audit_id":id.get()}))})
        }
        Evidence::Host(HostEvidence::PluginNetwork {
            operation,
            purpose,
            finding,
        }) => {
            object!({"network":format!("{operation:?}"),"purpose":purpose.as_str(),"finding":format!("{finding:?}")})
        }
        Evidence::Host(HostEvidence::Fallbacks(f)) => {
            let (complete, list) = match f {
                FallbackAssessment::Complete(c) => (true, c),
                FallbackAssessment::Incomplete(c) => (false, c),
            };
            let candidates: Vec<_> = list
                .iter()
                .map(|c| {
                    let status = match &c.status {
                        FallbackStatus::Available => object!("available"),
                        FallbackStatus::Untested => object!("untested"),
                        FallbackStatus::Failed(msg) => object!({"failed":msg}),
                        FallbackStatus::Incompatible(msg) => object!({"incompatible":msg}),
                    };
                    object!({"name":c.name,"status":status})
                })
                .collect();
            object!({"complete":complete,"candidates":candidates})
        }
    };
    object!({"audit_id":e.id.get(),"target":target(e.target),"reason":e.condition.reason.as_str(),
    "error":e.condition.error,"classification":classification,"evidence":evidence,"decision":decision(&e.decision),
    "component":e.origin.component,"plugin":e.origin.plugin,"policy":e.policy_version,
    "time_ms":e.timestamp.duration_since(SystemTime::UNIX_EPOCH).ok().map(|d|d.as_millis()),
    "file":e.location.file(),"line":e.location.line()})
}

struct Journal {
    log: MemoryAuditRecorder,
    publish: Option<Peer>,
    failed: std::sync::atomic::AtomicU64,
}
impl AuditRecorder for Journal {
    fn record(&self, e: &AuditEvent) -> std::result::Result<(), RecordError> {
        self.log.record(e)?;
        if let Some(p) = &self.publish
            && json(audit(e))
                .and_then(|b| p.invoke("admission.audit", &b))
                .is_err()
        {
            self.failed
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Err(RecordError::new("admission audit callback failed"));
        }
        Ok(())
    }
}

struct Admission {
    host: NetworkHost,
    origin: Origin,
    target: ManagedTarget,
    journal: Arc<Journal>,
    enforced: Arc<Mutex<Option<(Enforcement, bool)>>>,
    deadline: Option<Instant>,
    peer: Option<Peer>,
    listener: Option<services::GovernedRtspServer>,
}

fn safe(text: String) -> Result<String> {
    Purpose::new(&text).map_err(Error::invalid)?;
    Ok(text)
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let cfg: Config = parse(config)?;
    let origin = Origin {
        component: safe(cfg.component.unwrap_or_else(|| "host".into()))?,
        plugin: cfg.plugin.map(safe).transpose()?,
    };
    let publish = if cfg.publish_audit {
        Some(
            peer.clone()
                .ok_or_else(|| Error::invalid("missing audit peer"))?,
        )
    } else {
        None
    };
    let capacity = NonZeroUsize::new(cfg.capacity.unwrap_or(128).into())
        .ok_or_else(|| Error::invalid("zero audit capacity"))?;
    let journal = Arc::new(Journal {
        log: MemoryAuditRecorder::new(capacity),
        publish,
        failed: 0.into(),
    });
    let host = NetworkHost::new(journal.clone(), Arc::new(StderrEmergencyLog));
    let enforced = Arc::new(Mutex::new(None));
    let dest = enforced.clone();
    let callback = peer.clone();
    let enforce = move |a| {
        let delivered = callback.as_ref().is_some_and(|p| {
            json(action(a))
                .and_then(|b| p.invoke("admission.enforce", &b))
                .is_ok()
        });
        *dest.lock().unwrap_or_else(|e| e.into_inner()) = Some((a, delivered));
    };
    let target = if cfg.session {
        host.manage_session(enforce)
    } else {
        host.manage_request(enforce)
    };
    let deadline = cfg
        .deadline_ms
        .map(|ms| Instant::now() + Duration::from_millis(ms.into()));
    Ok(Box::new(Admission {
        host,
        origin,
        target,
        journal,
        enforced,
        deadline,
        peer,
        listener: None,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    reason: String,
    error: Option<String>,
}
impl Report {
    fn condition(self) -> Result<Condition> {
        let reason =
            ReasonCode::from_code(&self.reason).ok_or_else(|| Error::invalid("unknown reason"))?;
        Ok(Condition {
            reason,
            error: self.error.map(safe).transpose()?,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Assessment {
    condition: Report,
    evidence: Proof,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Proof {
    Observation,
    VerifiedSecurityViolation,
    Deadline,
    Fallbacks {
        complete: bool,
        candidates: Vec<Candidate>,
    },
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Candidate {
    name: String,
    status: Status,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Available,
    Untested,
    Failed(String),
    Incompatible(String),
}

fn assess(
    t: &mut ManagedTarget,
    origin: &Origin,
    request: Assessment,
    deadline: Option<Instant>,
) -> Result<Value> {
    let evidence = match request.evidence {
        Proof::Observation => HostEvidence::Observation,
        Proof::VerifiedSecurityViolation => HostEvidence::VerifiedSecurityViolation,
        Proof::Deadline => HostEvidence::PreparationDeadline {
            deadline: deadline.ok_or_else(|| Error::invalid("no deadline configured"))?,
            pending: None,
        },
        Proof::Fallbacks {
            complete,
            candidates,
        } => {
            let mut list = Vec::with_capacity(candidates.len());
            for c in candidates {
                let status = match c.status {
                    Status::Available => FallbackStatus::Available,
                    Status::Untested => FallbackStatus::Untested,
                    Status::Failed(why) => FallbackStatus::Failed(safe(why)?),
                    Status::Incompatible(why) => FallbackStatus::Incompatible(safe(why)?),
                };
                list.push(FallbackCandidate {
                    name: safe(c.name)?,
                    status,
                });
            }
            HostEvidence::Fallbacks(if complete {
                FallbackAssessment::Complete(list)
            } else {
                FallbackAssessment::Incomplete(list)
            })
        }
    };
    let receipt = t.assess(origin.clone(), request.condition.condition()?, evidence);
    Ok(object!({"audit_id":receipt.audit_id.get(),"decision":decision(&receipt.decision)}))
}

impl Endpoint for Admission {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "target" => json(target(self.target.id())),
            "policy" => json(services::POLICY_VERSION),
            "report" => {
                self.target
                    .reporter(self.origin.clone())
                    .report(parse::<Report>(input)?.condition()?);
                json(())
            }
            "assess" => json(assess(
                &mut self.target,
                &self.origin,
                parse(input)?,
                self.deadline,
            )?),
            "settle" | "withdraw" => {
                let s = self
                    .target
                    .shared_session()
                    .ok_or_else(|| Error::invalid("session required"))?;
                if method == "settle" {
                    json(s.settle().map(action))
                } else {
                    let receipt = s.assess_access_withdrawal(self.origin.clone());
                    json(
                        object!({"audit_id":receipt.audit_id.get(),"decision":decision(&receipt.decision)}),
                    )
                }
            }
            "enforcement" => json(
                self.enforced
                    .lock()
                    .map_err(|_| Error::failed("enforcement state unavailable"))?
                    .map(|(a, delivered)| object!({"action":action(a),"delivered":delivered})),
            ),
            "audit" => json(
                self.journal
                    .log
                    .snapshot()
                    .map_err(Error::failed)?
                    .iter()
                    .map(audit)
                    .collect::<Vec<_>>(),
            ),
            "delivery_failures" => json(
                self.journal
                    .failed
                    .load(std::sync::atomic::Ordering::Relaxed),
            ),
            "driver.core" => json(drivers::core_dependencies().collect::<Vec<_>>()),
            "driver.name" => json(drivers::name(&parse::<String>(input)?)),
            "driver.linux_module" => json(drivers::linux_module_name(&parse::<String>(input)?)),
            "driver.inspect" => {
                let v = drivers::inspect(&parse::<String>(input)?);
                json(object!({"state":v.state.as_str(),"detail":v.detail,"version":v.version}))
            }
            "driver.available" => json(drivers::dependencies_available(
                &parse::<Vec<DriverDependency>>(input)?,
                &Logger::stderr("admission"),
            )),
            "exchange.listen" | "exchange.serve" | "exchange.close" => self.exchange(method, input),
            _ => Err(Error::unsupported()),
        }
    }
}
