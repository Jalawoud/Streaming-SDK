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
    timeout_ms: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Effect {
    operation: Operation,
    scope: String,
    floor: String,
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
                timeout_ms,
            } = parse(input)?;
            let deadline = Instant::now()
                .checked_add(Duration::from_millis(timeout_ms))
                .ok_or_else(|| Error::invalid("invalid timeout"))?;
            let parent = self
                .0
                .last()
                .map(|(c, _)| c.chain().clone())
                .unwrap_or_else(|| CallChain::start(Principal::reviewed(origin)));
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
                .enter(&entry, Principal::reviewed(&next), Some(deadline))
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
