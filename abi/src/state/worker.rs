//! One-shot worker scope. The plugin opens a separate stdio endpoint for
//! state access during its callback so it never re-enters this handle.
use super::*;
use host::{
    logging::{FailureAction, Logger, Warning},
    outcome::{Completion, Decision},
};

pub(super) struct Worker(pub(super) Option<Peer>);

fn settle(reply: Result<Vec<u8>>, logger: &Logger) -> Completion<bool> {
    let parsed = reply.and_then(|bytes| parse::<Completion<bool>>(&bytes));
    if let Ok(completion) = parsed
        && completion.decision.check_result(completion.result).is_ok()
    {
        if let Some(warning) = completion.decision.explanation() {
            let _ = logger.record_warning(warning.clone());
        }
        return completion;
    }
    let warning = Warning::new(
        "Worker completion unavailable",
        "The callback failed or did not provide a consistent operation decision",
        "The worker cannot confirm the operation. The host retains its fallback choice.",
    )
    .for_operation("state.worker.run", FailureAction::FailOperation);
    Completion {
        result: false,
        decision: Decision::explained(logger, warning),
    }
}

impl Endpoint for Worker {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        if method != "worker.run" {
            return Err(Error::unsupported());
        }
        let peer = self
            .0
            .take()
            .ok_or_else(|| Error::failed("worker callback already consumed"))?;
        let mut observed = Decision::default();
        let result = WorkerState::run_with_context(|_, _, decision| {
            let logger = host::logging::worker::logger();
            let reply = settle(peer.invoke("worker.run", input), &logger);
            *decision = reply.decision.clone();
            observed = reply.decision;
            if reply.result { Ok(()) } else { Err(()) }
        })
        .is_ok();
        json(Completion {
            result,
            decision: observed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_and_inconsistent_decisions_fail_locally() {
        let logger = Logger::new(|_| Err(std::io::ErrorKind::BrokenPipe.into()));
        for response in [
            json(json!({"result":true})),
            json(json!({"result":false,"decision":{"disposition":"Fulfilled"}})),
            Err(Error::failed("untrusted payload")),
        ] {
            let reply = settle(response, &logger);
            assert!(!reply.result);
            assert!(reply.decision.check_result(false).is_ok());
            assert!(
                !String::from_utf8(json(reply).unwrap())
                    .unwrap()
                    .contains("untrusted payload")
            );
        }
        let reply = settle(
            json(json!({"result":true,"decision":{"disposition":"Fulfilled"}})),
            &logger,
        );
        assert!(reply.result);
        assert!(reply.decision.check_result(true).is_ok());
    }
}
