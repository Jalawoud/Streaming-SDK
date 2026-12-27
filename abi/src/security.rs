//! One trusted host policy, one deployment, one revocable activation per handle.
use crate::common::*;
use security_sdk::{
    Access, Binding, Combination, Decision, Mediator, NativeApproval, Operation, Policy, Request,
    WORKER_INTERFACE,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

mod chain;
mod guards;
#[cfg(any(target_os = "linux", windows))]
mod worker;

/// Return the same wire name used to check a trusted callback grant.
pub(crate) fn callback_name(point: security_sdk::callbacks::Callback) -> Result<&'static str> {
    guards::POINTS
        .iter()
        .find_map(|&(name, candidate)| (point == candidate).then_some(name))
        .ok_or_else(Error::unsupported)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    operation: Operation,
    access: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    grants: Vec<Operation>,
    #[serde(default)]
    confirmed: Vec<String>,
}
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    rules: Vec<Rule>,
    combinations: Vec<Combination>,
    #[cfg(any(target_os = "linux", windows))]
    sandbox: worker::Settings,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Activate {
    owner: String,
    scope: String,
    revision: u64,
    request: Request,
    approved: Vec<Operation>,
    #[serde(default)]
    confirmed: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Native {
    scope: String,
    request: Request,
    approval: NativeApproval,
    #[serde(default)]
    confirmed: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Check {
    scope: String,
    operation: Operation,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Dispatch {
    scope: String,
    operation: Operation,
    payload: Value,
}

#[derive(Default)]
struct Audit {
    entries: VecDeque<Value>,
    dropped: u64,
}

pub(crate) struct Security {
    policy: Policy,
    combinations: Vec<Combination>,
    audit: Arc<Mutex<Audit>>,
    pub(crate) live: Option<Mediator>,
    chain: chain::Stack,
    guards: guards::Guards,
    peer: Option<Peer>,
    #[cfg(any(target_os = "linux", windows))]
    pub(crate) worker: worker::Manager,
}

fn decision(d: Decision) -> &'static str {
    match d {
        Decision::Granted => "granted",
        Decision::WrongScope => "wrong_scope",
        Decision::Revoked => "revoked",
        Decision::Unapproved => "unapproved",
    }
}

fn access(name: &str) -> Result<Access> {
    Ok(match name {
        "ordinary" => Access::Ordinary,
        "user_only" => Access::UserOnly,
        "admin" => Access::Admin,
        "root_only" => Access::RootOnly,
        _ => return Err(Error::invalid("unknown operation access")),
    })
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    Ok(Box::new(configured(config, peer)?))
}
pub(crate) fn configured(config: &[u8], peer: Option<Peer>) -> Result<Security> {
    let config: Config = parse(config)?;
    let mut policy = Policy::default();
    for rule in config.rules {
        let access = access(&rule.access)?;
        policy
            .register(rule.operation, access)
            .map_err(Error::invalid)?;
    }
    policy
        .restrict_combinations(&config.combinations)
        .map_err(Error::invalid)?;
    let audit = Arc::new(Mutex::new(Audit::default()));
    let sink = audit.clone();
    policy.audit(move |e| {
        let mut log = sink.lock().unwrap_or_else(|e| e.into_inner());
        if log.entries.len() >= 256 {
            log.entries.pop_front();
            log.dropped = log.dropped.saturating_add(1);
        }
        // Do not retain unbounded or unvalidated caller-supplied identifiers.
        let valid = host::interfaces::Requirement::new(e.interface, e.major, 0)
            .validate_call(e.operation, "")
            .is_ok();
        log.entries.push_back(json!({
            "operation": valid.then_some(e.operation), "interface":valid.then_some(e.interface),
            "owner":e.binding.owner,"revision":e.binding.revision,
            "chain":e.chain.iter().map(|hop|hop.principal.binding().owner.as_str()).collect::<Vec<_>>(),
            "major": e.major,"decision":decision(e.decision),"delegated":e.delegated,
        }));
    });
    Ok(Security {
        policy,
        combinations: config.combinations,
        audit,
        live: None,
        chain: chain::Stack::default(),
        guards: guards::Guards::default(),
        peer,
        #[cfg(any(target_os = "linux", windows))]
        worker: worker::Manager::new(config.sandbox)?,
    })
}

impl Drop for Security {
    fn drop(&mut self) {
        if let Some(live) = &self.live {
            live.revoke();
        }
    }
}
impl Endpoint for Security {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "settings.access" | "client.permits_action" | "session.narrow" => {
                return guards::stateless(method, input);
            }
            "available" => {
                return json(
                    self.policy
                        .available(&parse(input)?)
                        .map_err(Error::invalid)?,
                );
            }
            "combinations.review" => {
                // Expose the same rule set validated at open. This preview
                // neither issues a grant nor remembers a confirmation.
                let Review { grants, confirmed } = parse(input)?;
                let matches: Vec<_> = self
                    .combinations
                    .iter()
                    .filter(|rule| rule.matches(&grants))
                    .map(|rule| json!({"id":rule.id, "action":rule.action}))
                    .collect();
                let satisfied = match Combination::check(&self.combinations, &grants, &confirmed) {
                    Ok(()) => true,
                    Err(security_sdk::InterfaceError::Denied) => false,
                    Err(err) => return Err(Error::failed(err)),
                };
                return json(json!({"matches":matches, "satisfied":satisfied}));
            }
            "activate" | "activate_native" => {
                if self.live.is_some() {
                    return Err(Error::invalid("activation already issued"));
                }
                let live = if method == "activate" {
                    let a: Activate = parse(input)?;
                    #[cfg(any(target_os = "linux", windows))]
                    self.worker.verify_scope(&a.scope)?;
                    let binding = Binding {
                        owner: a.owner,
                        scope: a.scope,
                        revision: a.revision,
                    };
                    self.policy
                        .activate_confirmed(binding, &a.request, a.approved, &a.confirmed)
                } else {
                    let n: Native = parse(input)?;
                    self.policy.activate_native_confirmed(
                        n.scope,
                        &n.request,
                        n.approval,
                        &n.confirmed,
                    )
                }
                .map_err(Error::failed)?;
                self.live = Some(live);
                return json(true);
            }
            "audit" => {
                let mut audit = self.audit.lock().unwrap_or_else(|e| e.into_inner());
                let result = json(json!({"entries":audit.entries,"dropped":audit.dropped}))?;
                *audit = Audit::default();
                return Ok(result);
            }
            #[cfg(any(target_os = "linux", windows))]
            "worker.resources" => return self.worker.resources(),
            #[cfg(not(any(target_os = "linux", windows)))]
            m if m.starts_with("worker.") => return Err(Error::unsupported()),
            _ => {}
        }
        let live = self
            .live
            .as_ref()
            .ok_or_else(|| Error::invalid("activation required"))?;
        match method {
            m if m.starts_with("chain.") => {
                self.chain
                    .call(m, input, &self.policy, live, self.peer.as_ref())
            }
            "check" | "dispatch" if !self.chain.idle() => {
                Err(Error::invalid("use chain.check inside a nested call"))
            }
            m if m.starts_with("callbacks.")
                || matches!(
                    m,
                    "permits_service" | "permits_edit" | "lease" | "lease.active"
                ) =>
            {
                if !self.chain.idle() {
                    return Err(Error::invalid("use chain.check inside a nested call"));
                }
                self.guards.call(method, input, live, self.peer.as_ref())
            }
            "status" => {
                let b = live.binding();
                let c = live.counts();
                json(
                    json!({"owner":b.owner,"scope":b.scope,"revision":b.revision,
                    "active":live.active(),"level":live.grants().level(),
                    "operations":live.grants().operations(),"granted":c.granted,"denied":c.denied}),
                )
            }
            "check" => {
                let Check {
                    scope,
                    operation: op,
                } = parse(input)?;
                json(decision(live.check(
                    &scope,
                    &op.interface,
                    op.major,
                    &op.operation,
                )))
            }
            "dispatch" => {
                let Dispatch {
                    scope,
                    operation,
                    payload,
                } = parse(input)?;
                let peer = self
                    .peer
                    .as_ref()
                    .ok_or_else(|| Error::invalid("host callback required"))?;
                if operation.interface == WORKER_INTERFACE {
                    return Err(Error::invalid("reserved worker channel"));
                }
                live.dispatch(&scope, &operation, |b| {
                    let request = json(
                        json!({"owner":b.owner,"scope":b.scope,"revision":b.revision,
                        "operation":operation,"payload":payload}),
                    )?;
                    peer.invoke("security.dispatch", &request)
                })
                .map_err(Error::failed)?
            }
            "revoke" => {
                self.guards.revoke();
                live.revoke();
                json(true)
            }
            #[cfg(any(target_os = "linux", windows))]
            m if m.starts_with("worker.") => {
                self.worker
                    .call(m, input, live, self.peer.as_ref(), &self.policy)
            }
            _ => Err(Error::unsupported()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn read() -> Value {
        json!({"interface":"example.document","major":1,"operation":"read"})
    }
    pub(super) fn write() -> Value {
        json!({"interface":"example.document","major":1,"operation":"write"})
    }
    pub(super) fn activation() -> Value {
        json!({"scope":"seat2","owner":"example.reader","revision":1,
        "request":{"required":[read()],"optional":[write()]},"approved":[read()]})
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    #[test]
    fn unavailable_workers_do_not_require_an_activation() {
        let mut endpoint = configured(None);
        for method in ["worker.resources", "worker.spawn"] {
            let err = endpoint.call(method, b"").unwrap_err();
            assert_eq!(err.code, Error::unsupported().code);
        }
    }
    pub(super) fn configured(peer: Option<Peer>) -> Box<dyn Endpoint> {
        open(
            &json(json!({"rules":[{"operation":read(),"access":"ordinary"},
                                   {"operation":write(),"access":"admin"}]}))
            .unwrap(),
            peer,
        )
        .unwrap()
    }
    pub(super) fn request(
        endpoint: &mut dyn Endpoint,
        method: &str,
        value: Value,
    ) -> Result<Value> {
        parse(&endpoint.call(method, &json(value)?)?)
    }
    #[test]
    fn approved_calls_only_and_live_revocation() {
        let peer = Peer::new(|method, bytes| {
            assert_eq!(method, "security.dispatch");
            let data: Value = parse(bytes)?;
            assert_eq!(data["owner"], "example.reader");
            assert_eq!(data["operation"], read());
            json(data["payload"].clone())
        });
        let mut endpoint = configured(Some(peer));
        let e = endpoint.as_mut();
        let mut a = activation();
        assert_eq!(
            request(e, "available", a["request"].clone()).unwrap(),
            json!([read()])
        );
        a["approved"] = json!([write(), read()]);
        assert!(request(e, "activate", a).is_err());
        request(e, "activate", activation()).unwrap();
        let query = json!({"scope":"seat2","operation":read(),"payload":123});
        assert_eq!(request(e, "dispatch", query.clone()).unwrap(), 123);
        let wrong = json!({"scope":"seat1","operation":read()});
        assert_eq!(request(e, "check", wrong).unwrap(), "wrong_scope");
        assert!(
            request(
                e,
                "dispatch",
                json!({"scope":"seat2","operation":write(),"payload":null})
            )
            .is_err()
        );
        request(e, "revoke", Value::Null).unwrap();
        assert!(request(e, "dispatch", query).is_err());
        assert!(request(e, "activate", activation()).is_err());
        let status = request(e, "status", Value::Null).unwrap();
        assert_eq!(status["active"], false);
        assert_eq!(status["granted"], 1);
        assert_eq!(status["denied"], 3);
        let events = request(e, "audit", Value::Null).unwrap();
        assert_eq!(events["entries"][3]["decision"], "revoked");
        assert_eq!(
            request(e, "audit", Value::Null).unwrap()["entries"],
            json!([])
        );
        #[cfg(any(target_os = "linux", windows))]
        assert!(e.call("worker.spawn", b"untrusted").is_err());
    }
    #[test]
    fn combination_review_has_no_authority() {
        let archive = json!({"interface":"example.document","major":1,"operation":"archive"});
        let mut endpoint = open(
            &json(json!({"rules":[{"operation":read(),"access":"ordinary"},
                {"operation":write(),"access":"ordinary"}],"combinations":[
                {"id":"both","action":"confirm","left":[read()],"right":[write()]},
                {"id":"pair","action":"deny","left":[write()],"right":[archive]}]}))
            .unwrap(),
            None,
        )
        .unwrap();
        let e = endpoint.as_mut();
        let review = "combinations.review";
        let pair = json!({"grants":[read(),write()],"confirmed":["both"]});
        assert_eq!(
            request(e, review, pair.clone()).unwrap(),
            json!({"matches":[{"id":"both","action":"confirm"}],"satisfied":true})
        );
        let every = json!({"grants":[read(),write(),archive],"confirmed":["both","pair"]});
        assert_eq!(
            request(e, review, every).unwrap(),
            json!({"matches":[{"id":"both","action":"confirm"},{"id":"pair","action":"deny"}],
                "satisfied":false})
        );
        for stale in [json!(["both", "both"]), json!(["extra"]), json!([])] {
            let input = json!({"grants":[read(),write()],"confirmed":stale});
            assert_eq!(request(e, review, input).unwrap()["satisfied"], false);
        }
        assert!(e.call("status", b"").is_err());
        let mut a = activation();
        a["approved"] = pair["grants"].clone();
        assert!(request(e, "activate", a.clone()).is_err());
        a["confirmed"] = pair["confirmed"].clone();
        request(e, "activate", a).unwrap();
        let before = e.call("status", b"").unwrap();
        request(e, review, pair).unwrap();
        assert_eq!(e.call("status", b"").unwrap(), before);
        assert_eq!(
            request(e, "audit", Value::Null).unwrap()["entries"],
            json!([])
        );
    }
    #[test]
    fn requires_operator_confirmation() {
        let mut endpoint = open(
            &json(json!({"rules":[{"operation":read(),"access":"ordinary"},
            {"operation":write(),"access":"ordinary"}],"combinations":[
            {"id":"both","action":"confirm","left":[read()],"right":[write()]}]}))
            .unwrap(),
            None,
        )
        .unwrap();
        let mut a = activation();
        a["approved"] = json!([read(), write()]);
        assert!(request(endpoint.as_mut(), "activate", a.clone()).is_err());
        a["confirmed"] = json!(["both"]);
        assert_eq!(request(endpoint.as_mut(), "activate", a).unwrap(), true);
    }
    #[test]
    fn bounded_audit_reports_loss() {
        let mut endpoint = configured(None);
        let e = endpoint.as_mut();
        request(e, "activate", activation()).unwrap();
        for _ in 0..260 {
            request(e, "check", json!({"scope":"seat2","operation":read()})).unwrap();
        }
        let report = request(e, "audit", Value::Null).unwrap();
        assert_eq!(report["dropped"], 4);
        assert_eq!(report["entries"].as_array().unwrap().len(), 256);
    }
    #[test]
    fn missing_host_callback_is_not_success() {
        let mut endpoint = configured(None);
        let e = endpoint.as_mut();
        request(e, "activate", activation()).unwrap();
        assert!(
            request(
                e,
                "dispatch",
                json!({"scope":"seat2","operation":read(),"payload":null})
            )
            .is_err()
        );
        assert_eq!(request(e, "status", Value::Null).unwrap()["granted"], 0);
    }
}
