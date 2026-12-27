//! One trusted host admission authority. Never hand this endpoint to a guest.
use crate::common::*;
use host::{drivers::DriverDependency, logging::Logger, network::Purpose};
use reporting_sdk::{Classification, Condition, ReasonCode};
use serde::Deserialize;
use serde_json::{Value, json as object};
use services::{
    AuditEvent, AuditRecorder, Decision, EmergencyLogger, Enforcement, Evidence,
    FallbackAssessment, FallbackCandidate, FallbackStatus, HostEvidence, ManagedTarget,
    MemoryAuditRecorder, NetworkHost, Origin, RecordError, StderrEmergencyLog, TargetId,
    TargetKind, drivers,
};
use std::{
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

mod exchange;
mod grants;
pub(crate) use grants::{RequestGrant, SessionGrant};
mod sharing;
#[cfg(test)]
mod tests;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    session: bool,
    stages: Vec<String>,
    component: Option<String>,
    plugin: Option<String>,
    capacity: Option<u16>,
    deadline_ms: Option<u32>,
    publish_audit: bool,
    emergency_callback: bool,
    diagnostic_callback: bool,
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
            use services::PluginNetworkOperation as Op;
            // Preserve the existing display string and give callers a typed address
            // and operation mapping that does not rely on Rust debug formatting.
            let endpoint = match operation {
                Op::ConnectTcp { peer } => object!({"operation":"connect_tcp","peer":peer}),
                Op::ConnectUdp { peer } => object!({"operation":"connect_udp","peer":peer}),
                Op::ListenTcp { bind } => object!({"operation":"listen_tcp","bind":bind}),
                Op::ListenRtsp { bind } => object!({"operation":"listen_rtsp","bind":bind}),
                Op::AcceptTcp { local, peer } => {
                    object!({"operation":"accept_tcp","local":local,"peer":peer})
                }
                Op::AcceptRtsp { local, peer } => {
                    object!({"operation":"accept_rtsp","local":local,"peer":peer})
                }
            };
            object!({"network":format!("{operation:?}"),"endpoint":endpoint,"purpose":purpose.as_str(),"finding":format!("{finding:?}")})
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
    states: grants::States,
    log: Arc<MemoryAuditRecorder>,
    publish: Option<Peer>,
    failed: std::sync::atomic::AtomicU64,
}
impl AuditRecorder for Journal {
    fn record(&self, e: &AuditEvent) -> std::result::Result<(), RecordError> {
        self.states.record(e);
        self.log.record(e)?;
        if let Some(p) = &self.publish
            && sharing::notify(p, "admission.audit", audit(e)).is_err()
        {
            self.failed
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Err(RecordError::new("admission audit callback failed"));
        }
        Ok(())
    }
}

struct Emergency(Peer);

impl EmergencyLogger for Emergency {
    fn record_failure(&self, event: &AuditEvent, error: &RecordError) {
        let notice = object!({"event":audit(event),"error":error.to_string()});
        if sharing::notify(&self.0, "admission.emergency", notice).is_err() {
            StderrEmergencyLog.record_failure(event, error);
        }
    }
}

struct Admission {
    host: NetworkHost,
    origin: Origin,
    target: grants::Slot,
    state: Arc<grants::State>,
    gate: Option<Arc<services::SharedSession>>,
    reporter: reporting_sdk::Reporter,
    stages: Vec<&'static str>,
    armed: std::cell::RefCell<std::sync::Weak<grants::Attempt>>,
    journal: Arc<Journal>,
    enforced: Arc<Mutex<Option<(Enforcement, bool)>>>,
    deadline: Option<Instant>,
    peer: Option<Peer>,
    listener: Option<services::GovernedRtspServer>,
    logger: Logger,
    network: Option<Box<dyn Endpoint>>,
}

fn safe(text: String) -> Result<String> {
    Purpose::new(&text).map_err(Error::invalid)?;
    Ok(text)
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let count = crate::shared::shared_count();
    if count > 1 {
        return Err(Error::invalid("expected at most one admission capability"));
    }
    if let Some(parent) = shared::<grants::Host>() {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct FollowOn {
            session: bool,
        }
        if !parse::<FollowOn>(config)?.session || peer.is_some() {
            return Err(Error::invalid(
                "use a follow-on session with the original host callbacks",
            ));
        }
        return Ok(manage((*parent).clone(), true));
    }
    if let Some(session) = shared::<sharing::Session>() {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Existing {}
        parse::<Existing>(config)?;
        if peer.is_some() {
            return Err(Error::invalid("shared session retains its original peer"));
        }
        return Ok(Box::new(sharing::Bound(session)));
    }
    if count != 0 {
        return Err(Error::invalid("unexpected admission capability"));
    }
    let cfg: Config = parse(config)?;
    let component = safe(cfg.component.unwrap_or_else(|| "host".into()))?;
    let origin = match cfg.plugin {
        Some(id) => Origin::plugin(component, safe(id)?),
        None => Origin::component(component),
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
        states: Default::default(),
        log: Arc::new(MemoryAuditRecorder::new(capacity)),
        publish,
        failed: 0.into(),
    });
    let emergency: Arc<dyn EmergencyLogger> = if cfg.emergency_callback {
        Arc::new(Emergency(
            peer.clone()
                .ok_or_else(|| Error::invalid("missing emergency peer"))?,
        ))
    } else {
        Arc::new(StderrEmergencyLog)
    };
    let owner = origin.plugin.as_deref().unwrap_or(&origin.component);
    let stderr = Logger::stderr(owner);
    let logger = if cfg.diagnostic_callback {
        let sink = peer
            .clone()
            .ok_or_else(|| Error::invalid("missing diagnostic peer"))?;
        let fallback = stderr.forwarded();
        Logger::with_diagnostics(move |diagnostic| {
            use host::logging::Diagnostic;
            if sink
                .invoke("admission.diagnostic", &serde_json::to_vec(diagnostic)?)
                .is_ok()
            {
                return Ok(());
            }
            match diagnostic {
                Diagnostic::Failure(v) => fallback.record(v.clone()),
                Diagnostic::Warning(v) => fallback.record_warning(v.clone()),
                Diagnostic::Log(v) => fallback.record_log(v.clone()),
            }
        })
        .with_owner(owner)
    } else {
        stderr
    };
    let host = NetworkHost::new(journal.clone(), emergency);
    let deadline = cfg
        .deadline_ms
        .map(|ms| Instant::now() + Duration::from_millis(ms.into()));
    let stages = exchange::register(cfg.stages)?;
    Ok(manage(
        grants::Host {
            host,
            origin,
            journal,
            deadline,
            peer,
            logger,
            stages,
        },
        cfg.session,
    ))
}
fn manage(context: grants::Host, session: bool) -> Box<dyn Endpoint> {
    let grants::Host {
        host,
        origin,
        journal,
        deadline,
        peer,
        logger,
        stages,
    } = context;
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
    let target = if session {
        host.manage_session(enforce)
    } else {
        host.manage_request(enforce)
    };
    Box::new(Admission {
        host,
        state: journal.states.register(target.id()),
        gate: target.shared_session().map(Arc::new),
        reporter: target.reporter(origin.clone()),
        origin,
        target: Arc::new(Mutex::new(Some(target))),
        stages,
        armed: Default::default(),
        journal,
        enforced,
        deadline,
        peer,
        listener: None,
        network: None,
        logger,
    })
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

/// Decode evidence provided only by a trusted host. The deadline always
/// comes from the adapter's own clock, never from the assessment payload.
pub(crate) fn assessment(
    input: &[u8],
    deadline: Option<Instant>,
) -> Result<(Condition, HostEvidence)> {
    proof(parse(input)?, deadline)
}

fn proof(request: Assessment, deadline: Option<Instant>) -> Result<(Condition, HostEvidence)> {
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
    Ok((request.condition.condition()?, evidence))
}

fn assess(
    t: &mut ManagedTarget,
    origin: &Origin,
    (condition, evidence): (Condition, HostEvidence),
) -> Value {
    let receipt = t.assess(origin.clone(), condition, evidence);
    object!({"audit_id":receipt.audit_id.get(),"decision":decision(&receipt.decision)})
}

impl Endpoint for Admission {
    fn share(&self, name: &str) -> Result<Shared> {
        match name {
            "admission_host" if self.gate.is_none() => Ok(Shared::new(grants::Host {
                host: self.host.clone(),
                origin: self.origin.clone(),
                journal: self.journal.clone(),
                deadline: self.deadline,
                peer: self.peer.clone(),
                logger: self.logger.clone(),
                stages: self.stages.clone(),
            })),
            "request" if self.gate.is_none() => Ok(Shared::new(RequestGrant::new(self, None))),
            "active_session" if self.gate.is_some() => {
                Ok(Shared::new(SessionGrant::new(self, None)))
            }
            "exchange" if self.origin.plugin.is_some() && self.peer.is_some() => {
                let mut armed = self.armed.borrow_mut();
                if armed.upgrade().is_some() {
                    return Err(Error::invalid("exchange already armed"));
                }
                let attempt = Arc::new(grants::Attempt::default());
                *armed = Arc::downgrade(&attempt);
                Ok(Shared::new(RequestGrant::new(self, Some(attempt))))
            }
            "session" => Ok(Shared::new(sharing::Session {
                gate: self
                    .gate
                    .clone()
                    .ok_or_else(|| Error::invalid("session required"))?,
                state: self.state.clone(),
                origin: self.origin.clone(),
                journal: self.journal.clone(),
                enforced: self.enforced.clone(),
            })),
            // A plugin-scoped origin may only attach grants for its existing
            // identity via network.open. Exporting the host would allow rebinding.
            "network" if self.origin.plugin.is_none() => {
                Ok(Shared::new(crate::network::Authority {
                    host: self.host.clone(),
                    audit: self.journal.log.clone(),
                }))
            }
            _ => Err(Error::unsupported()),
        }
    }
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "target" | "policy" | "audit" | "enforcement" | "delivery_failures" => {
                sharing::read_status(self.state.id, &self.journal, &self.enforced, method)
            }
            "report" => {
                self.reporter.report(parse::<Report>(input)?.condition()?);
                json(())
            }
            "assess" => {
                sharing::ensure_idle()?;
                let mut slot = self
                    .target
                    .try_lock()
                    .map_err(|_| Error::failed("target busy"))?;
                json(assess(
                    slot.as_mut()
                        .ok_or_else(|| Error::invalid("target transferred"))?,
                    &self.origin,
                    self.state.assessment(input, self.deadline)?,
                ))
            }
            "settle" | "withdraw" => {
                let s = self
                    .gate
                    .as_ref()
                    .ok_or_else(|| Error::invalid("session required"))?;
                sharing::session_call(s, &self.state, &self.origin, method)
            }
            "driver.core" => json(drivers::core_dependencies().collect::<Vec<_>>()),
            "driver.name" => json(drivers::name(&parse::<String>(input)?)),
            "driver.linux_module" => json(drivers::linux_module_name(&parse::<String>(input)?)),
            "driver.inspect" => {
                let v = drivers::inspect(&parse::<String>(input)?);
                json(object!({"state":v.state.as_str(),"detail":v.detail,"version":v.version}))
            }
            "driver.available" => json(drivers::dependencies_available(
                &parse::<Vec<DriverDependency>>(input)?,
                &self.logger,
            )),
            "network.open" => {
                if self.network.is_some() {
                    return Err(Error::invalid("network already open"));
                }
                let id = self
                    .origin
                    .plugin
                    .as_deref()
                    .ok_or_else(|| Error::invalid("host-bound plugin identity required"))?;
                self.network = Some(crate::network::open_host(
                    self.host.clone(),
                    self.peer.clone(),
                    None,
                    Some(id),
                )?);
                json(())
            }
            "network.call" => {
                let (name, bytes) = input.split_at(
                    input
                        .iter()
                        .position(|&c| c == b'\n')
                        .ok_or_else(|| Error::invalid("expected network method and LF"))?,
                );
                let name = std::str::from_utf8(name).map_err(Error::invalid)?;
                if name == "audit" {
                    return Err(Error::invalid("read the admission journal directly"));
                }
                self.network
                    .as_mut()
                    .ok_or_else(|| Error::invalid("network is closed"))?
                    .call(name, &bytes[1..])
            }
            "network.close" => json(self.network.take().is_some()),
            "exchange.listen" | "exchange.serve" | "exchange.close" => self.exchange(method, input),
            _ => Err(Error::unsupported()),
        }
    }
}
