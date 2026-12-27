//! Synchronous reviewed, host-authorized nested calls on a single connection.
use super::*;
mod deferred;
use security_sdk::{Call, CallChain, Principal};
use std::time::{Duration, Instant};
#[derive(Default)]
pub(super) struct Stack(Vec<(Call, Mediator)>, deferred::Jobs);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Enter {
    entry: Operation,
    receiver: Activate,
    #[serde(default)]
    refresh: bool,
    timeout_ms: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Effect {
    operation: Operation,
    scope: String,
    floor: String,
}
fn principal(live: &Mediator, refresh: bool, peer: Option<&Peer>) -> Result<Principal> {
    if !refresh {
        return Ok(Principal::reviewed(live));
    }
    let peer = peer
        .cloned()
        .ok_or_else(|| Error::invalid("missing refresh callback"))?;
    let b = live.binding();
    let args = json(
        json!({"owner":b.owner,"revision":b.revision,"scope":b.scope,"operations":live.grants().operations(),"level":live.grants().level()}),
    )?;
    Ok(Principal::reviewed_with_refresh(live, move || {
        peer.invoke("security.refresh", &args)
            .and_then(|v| parse::<bool>(&v))
            .unwrap_or(false)
    }))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Contribution {
    entry: Operation,
    source: Source,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
enum Source {
    Configured {
        owner: String,
        routes: Vec<Operation>,
    },
    Reviewed(Activate),
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Combined {
    sources: Vec<Contribution>,
    effect: Effect,
}
fn combined(mut chain: CallChain, request: Combined, policy: &Policy) -> Result<Vec<u8>> {
    for contribution in request.sources {
        let entry = contribution.entry;
        security_sdk::Requirement::new(&entry.interface, entry.major, 0)
            .validate_call(&entry.operation, "")
            .map_err(Error::invalid)?;
        let source = match contribution.source {
            Source::Configured { owner, routes } => {
                if owner.is_empty() {
                    return Err(Error::invalid("missing source owner"));
                }
                for op in &routes {
                    security_sdk::Requirement::new(&op.interface, op.major, 0)
                        .validate_call(&op.operation, "")
                        .map_err(Error::invalid)?;
                }
                Principal::configured(&owner, &routes)
            }
            Source::Reviewed(a) => {
                let b = Binding {
                    owner: a.owner,
                    scope: a.scope,
                    revision: a.revision,
                };
                Principal::reviewed(
                    &policy
                        .activate_confirmed(b, &a.request, a.approved, &a.confirmed)
                        .map_err(Error::failed)?,
                )
            }
        };
        chain = chain.contributed(&entry, source).map_err(Error::failed)?;
    }
    let effect = request.effect;
    json(decision(chain.check(
        &effect.scope,
        &effect.operation,
        access(&effect.floor)?,
    )))
}
impl Stack {
    pub(super) fn idle(&self) -> bool {
        self.0.is_empty()
    }
    pub(super) fn call(
        &mut self,
        method: &str,
        input: &[u8],
        policy: &Policy,
        origin: &Mediator,
        peer: Option<&Peer>,
    ) -> Result<Vec<u8>> {
        if method == "chain.enter" {
            let Enter {
                entry,
                receiver,
                refresh,
                timeout_ms,
            } = parse(input)?;
            let deadline = Instant::now()
                .checked_add(Duration::from_millis(timeout_ms))
                .ok_or_else(|| Error::invalid("invalid timeout"))?;
            let parent = match self.0.last() {
                Some((c, _)) => c.chain().clone(),
                None => CallChain::start(principal(origin, refresh, peer)?),
            };
            if entry.interface == WORKER_INTERFACE
                || parent.check(&parent.actor().binding().scope, &entry, Access::Ordinary)
                    != Decision::Granted
            {
                return Err(Error::failed("entry denied"));
            }
            let b = Binding {
                owner: receiver.owner,
                scope: receiver.scope,
                revision: receiver.revision,
            };
            let next = policy
                .activate_confirmed(b, &receiver.request, receiver.approved, &receiver.confirmed)
                .map_err(Error::failed)?;
            let call = parent
                .enter(&entry, principal(&next, refresh, peer)?, Some(deadline))
                .map_err(Error::failed)?;
            self.0.push((call, next));
            return json(self.0.len());
        }
        if method == "chain.run_deferred" {
            if !self.idle() {
                return Err(Error::failed("call in progress"));
            }
            return self.1.run(
                input,
                peer.ok_or_else(|| Error::invalid("host callback required"))?,
            );
        }
        let (call, actor) = self
            .0
            .last_mut()
            .ok_or_else(|| Error::invalid("no current call"))?;
        match method {
            "chain.contributed" => combined(call.chain().clone(), parse(input)?, policy),
            "chain.status" => {
                let c = call.chain();
                let hops=c.hops().iter().map(|h|json!({"owner":h.principal.binding().owner,"level":h.principal.level(),"reviewed":h.principal.is_reviewed(),"entry":h.entry})).collect::<Vec<_>>();
                json(
                    json!({"hops":hops,"active":c.active(),"deferred":c.is_deferred(),"remaining_ms":c.deadline().map(|d|d.saturating_duration_since(Instant::now()).as_millis())}),
                )
            }
            "chain.refresh" => json(call.chain().refresh()),
            "chain.delegated" => json(call.chain().delegated(&parse(input)?)),
            "chain.defer" => self.1.submit(
                input,
                call.chain(),
                peer.ok_or_else(|| Error::invalid("host callback required"))?,
            ),
            "chain.check" => {
                let Effect {
                    scope,
                    operation,
                    floor,
                } = parse(input)?;
                json(decision(call.chain().check(
                    &scope,
                    &operation,
                    access(&floor)?,
                )))
            }
            "chain.delegate" => {
                let Check { scope, operation } = parse(input)?;
                call.delegate(&scope, &operation).map_err(Error::failed)?;
                json(true)
            }
            "chain.revoke" => {
                actor.revoke();
                json(true)
            }
            "chain.complete" | "chain.cancel" => {
                let (call, _) = self
                    .0
                    .pop()
                    .ok_or_else(|| Error::invalid("no current call"))?;
                if method == "chain.complete" {
                    if !call.chain().active() {
                        return Err(Error::failed("call expired or revoked"));
                    }
                    call.complete();
                }
                json(self.0.len())
            }
            _ => Err(Error::unsupported()),
        }
    }
}

#[test]
fn delegation_is_bound_to_current_call() {
    use super::tests::*;
    let mut endpoint = configured(None);
    let e = endpoint.as_mut();
    request(e, "activate", activation()).unwrap();
    let receiver = json!({"owner":"provider","scope":"seat2","revision":3,"request":{"level":"admin","required":[write()]},"approved":[write()]});
    let enter = json!({"entry":read(),"receiver":receiver,"timeout_ms":5000});
    let effect = json!({"operation":write(),"scope":"seat2","floor":"admin"});
    assert_eq!(request(e, "chain.enter", enter.clone()).unwrap(), 1);
    assert_eq!(
        request(e, "chain.check", effect.clone()).unwrap(),
        "unapproved"
    );
    request(
        e,
        "chain.delegate",
        json!({"scope":"seat2","operation":write()}),
    )
    .unwrap();
    assert_eq!(
        request(e, "chain.check", effect.clone()).unwrap(),
        "granted"
    );
    request(e, "chain.complete", Value::Null).unwrap();
    request(e, "chain.enter", enter).unwrap();
    assert_eq!(
        request(e, "chain.check", effect.clone()).unwrap(),
        "unapproved"
    );
    request(e, "revoke", Value::Null).unwrap();
    assert_eq!(request(e, "chain.check", effect).unwrap(), "revoked");
    assert!(request(e, "chain.complete", Value::Null).is_err());
}

#[test]
fn combined_effect_preserves_contributor_and_review_floor() {
    use super::tests::*;
    let mut endpoint = configured(Some(Peer::new(|m, _| {
        assert_eq!(m, "security.refresh");
        json(true)
    })));
    let e = endpoint.as_mut();
    let mut origin = activation();
    origin["request"]["level"] = json!("admin");
    origin["approved"] = json!([read(), write()]);
    request(e, "activate", origin).unwrap();
    let receiver = json!({"owner":"provider","scope":"seat2","revision":3,"request":{"level":"admin","required":[write()]},"approved":[write()]});
    request(
        e,
        "chain.enter",
        json!({"entry":read(),"receiver":receiver,"timeout_ms":5000,"refresh":true}),
    )
    .unwrap();
    assert_eq!(request(e, "chain.refresh", Value::Null).unwrap(), true);
    let status = request(e, "chain.status", Value::Null).unwrap();
    assert_eq!(status["hops"][1]["owner"], "provider");
    assert_eq!(
        request(
            e,
            "chain.check",
            json!({"scope":"seat2","operation":write(),"floor":"admin"})
        )
        .unwrap(),
        "granted"
    );
    let combined = json!({"sources":[{"entry":read(),"source":{"configured":{"owner":"other","routes":[write()]}}}],"effect":{"operation":write(),"scope":"seat2","floor":"admin"}});
    assert_eq!(
        request(e, "chain.contributed", combined).unwrap(),
        "unapproved"
    );
}
