use super::*;
use host::interfaces::DeferredId;
use security_sdk::{DeferredQueue, InterfaceError};
use std::num::NonZeroUsize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Submit {
    scope: String,
    operation: Operation,
    timeout_ms: u64,
    payload: Value,
}

pub(super) struct Jobs(DeferredQueue<Vec<u8>>);
impl Default for Jobs {
    fn default() -> Self {
        Self(DeferredQueue::new(NonZeroUsize::new(32).unwrap()))
    }
}
impl Jobs {
    pub(super) fn submit(
        &mut self,
        input: &[u8],
        chain: &CallChain,
        peer: &Peer,
    ) -> Result<Vec<u8>> {
        if input.len() > 1024 * 1024 {
            return Err(Error::invalid("deferred request too large"));
        }
        let Submit {
            scope,
            operation,
            timeout_ms,
            payload,
        } = parse(input)?;
        let expires = Instant::now()
            .checked_add(Duration::from_millis(timeout_ms))
            .ok_or_else(|| Error::invalid("invalid timeout"))?;
        let source = chain.origin().binding();
        let target = chain.actor().binding();
        let request = json(
            json!({"origin":source.owner,"origin_revision":source.revision,"origin_scope":source.scope,
            "receiver":target.owner,"revision":target.revision,"scope":scope,"entry":chain.hops().get(1).and_then(|h|h.entry.as_ref()),
            "operation":operation,"payload":payload,"timeout_ms":timeout_ms}),
        )?;
        if !parse::<bool>(&peer.invoke("security.defer_approve", &request)?)? {
            return Err(Error::failed(InterfaceError::Denied));
        }
        let job = chain
            .defer(&scope, &operation, expires, request)
            .map_err(Error::failed)?;
        let mut id = [0; 16];
        getrandom::fill(&mut id).map_err(Error::failed)?;
        self.0
            .push(DeferredId::new(id), job)
            .map_err(Error::failed)?;
        json(id)
    }
    pub(super) fn run(&mut self, input: &[u8], peer: &Peer) -> Result<Vec<u8>> {
        let id: DeferredId = parse(input)?;
        let job = self.0.take(id).map_err(Error::failed)?;
        let receiver = job.source().actor().clone();
        let scope = receiver.binding().scope.clone();
        job.run(
            &receiver,
            &scope,
            |_, _| true,
            |chain, _, request| {
                // Reverify both approvals and the pinned resource using only
                // the stored request. A consumed receipt cannot retry an effect.
                let permitted = peer
                    .invoke("security.defer_recheck", &request)
                    .and_then(|reply| parse::<bool>(&reply))
                    .unwrap_or(false);
                if !permitted || !chain.refresh() {
                    return Err(InterfaceError::Denied);
                }
                peer.invoke("security.defer_dispatch", &request)
                    .map_err(|_| InterfaceError::ProviderFailed)
            },
        )
        .map_err(Error::failed)
    }
}

#[test]
fn job_only_runs_after_completion_and_once() {
    use crate::security::tests::*;
    let peer = Peer::new(|method, input| {
        let args: Value = parse(input)?;
        assert_eq!(args["origin"], "example.reader");
        match method {
            "security.defer_approve" | "security.defer_recheck" => json(true),
            "security.defer_dispatch" => json(&args["payload"]),
            _ => panic!("unknown method"),
        }
    });
    let mut endpoint = configured(Some(peer));
    let e = endpoint.as_mut();
    request(e, "activate", activation()).unwrap();
    let receiver = json!({"owner":"provider","scope":"seat2","revision":3,"request":{"level":"admin","required":[write()]},"approved":[write()]});
    let enter = json!({"entry":read(),"receiver":receiver,"timeout_ms":5000});
    let effect = json!({"operation":write(),"scope":"seat2","timeout_ms":5000,"payload":{"item":"original"}});
    for done in [false, true] {
        request(e, "chain.enter", enter.clone()).unwrap();
        let id = request(e, "chain.defer", effect.clone()).unwrap();
        assert!(request(e, "chain.run_deferred", id.clone()).is_err());
        request(
            e,
            if done {
                "chain.complete"
            } else {
                "chain.cancel"
            },
            Value::Null,
        )
        .unwrap();
        let reply = request(e, "chain.run_deferred", id.clone());
        if done {
            assert_eq!(reply.unwrap(), effect["payload"])
        } else {
            assert!(reply.is_err());
        }
        assert!(request(e, "chain.run_deferred", id).is_err());
    }
}
