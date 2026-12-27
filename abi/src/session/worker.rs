//! Server-side worker endpoints. The SDK owns framing, authenticated caller
//! checks, and cleanup. The foreign process may not select the caller.
use super::*;
use host::{
    interfaces::{InterfaceError, Requirement, worker::Router},
    lifecycle::ProviderContext,
    logging::Warning,
    session::{processing, worker},
};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Listener,
    Frame,
    Processing,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Publish {
    interface: String,
    mode: Mode,
    #[serde(default)]
    operations: Vec<String>,
}

fn plan<T: DeserializeOwned>(
    peer: &Peer,
    method: &str,
    stream: &StreamInfo,
    ctx: &ProviderContext,
    decision: &mut Decision,
) -> std::result::Result<T, InterfaceError> {
    let response = json(stream)
        .and_then(|b| peer.invoke(method, &b))
        .and_then(|b| parse::<Completion<std::result::Result<T, ()>>>(&b));
    if let Ok(reply) = response
        && reply.decision.check_result(reply.result.is_ok()).is_ok()
    {
        *decision = reply.decision;
        if let Some(w) = decision.explanation() {
            let _ = ctx.logger().record_warning(w.clone());
        }
        return reply.result.map_err(|_| InterfaceError::ProviderFailed);
    }
    *decision = Decision::explained(
        ctx.logger(),
        Warning::new(
            "Session plan unavailable",
            "Session worker returned an invalid operation reply",
            "No plan can be confirmed for this call",
        )
        .for_operation(method, FailureAction::FailOperation),
    );
    Err(InterfaceError::ProviderFailed)
}

fn router(id: &str, operations: &[String], peer: &Peer) -> Result<Router<'static>> {
    let mut router = Router::new(id, 1, 0);
    macro_rules! add {
        ($hook:ident,$operation:literal) => {{
            let target = peer.clone();
            worker::add_plan(
                &mut router,
                processing::$hook.method(id, 1, 0, $operation),
                move |stream, context, decision| {
                    plan(
                        &target,
                        concat!("session.", $operation),
                        stream,
                        context,
                        decision,
                    )
                },
            )
            .map_err(Error::invalid)?;
        }};
    }
    for op in operations {
        match op.as_str() {
            "audio_plan" => add!(AUDIO_PLAN, "audio_plan"),
            "gamepad_plan" => add!(GAMEPAD_PLAN, "gamepad_plan"),
            "input_plan" => add!(INPUT_PLAN, "input_plan"),
            "launch_plan" => add!(LAUNCH_PLAN, "launch_plan"),
            _ => return Err(Error::invalid("unknown processing operation")),
        }
    }
    router.descriptor().validate().map_err(Error::invalid)?;
    Ok(router)
}
impl Session {
    pub(super) fn publish(&mut self, input: &[u8]) -> Result<Vec<u8>> {
        let Publish {
            interface,
            mode,
            operations,
        } = parse(input)?;
        Requirement::new(&interface, 1, 0)
            .validate()
            .map_err(Error::invalid)?;
        if self.prepared.is_some() || (!operations.is_empty() && !matches!(mode, Mode::Processing))
        {
            return Err(Error::invalid("incompatible worker registration"));
        }
        let peer = self.filters.peer.clone().ok_or_else(Error::unsupported)?;
        let result = match mode {
            Mode::Listener => worker::publish(
                &interface,
                self.listener.take().ok_or_else(Error::unsupported)?,
            ),
            Mode::Frame => {
                worker::publish_frame_plan(&interface, move |stream, context, decision| {
                    plan(&peer, "session.frame_plan", stream, context, decision)
                })
            }
            Mode::Processing => router(&interface, &operations, &peer)?.publish(),
        };
        let cleanup = self.retire();
        result?;
        cleanup?;
        Ok(vec![])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use host::interfaces::worker::Invocation;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    #[test]
    fn caller_checked_before_plan() {
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let peer = Peer::new(move |name, _| {
            assert_eq!(name, "session.input_plan");
            count.fetch_add(1, Ordering::Relaxed);
            Ok(br#"{"result":{"Ok":{"pointer_percent":80}},"decision":{"disposition":"Fulfilled"}}"#.to_vec())
        });
        let mut router = router("sample.session", &["input_plan".into()], &peer).unwrap();
        let scope = ProviderScope::new(Logger::new(|_| Ok(())));
        for caller in ["other", worker::MOONLIGHT] {
            let request = Invocation {
                caller: caller.into(),
                operation: "input_plan".into(),
                payload: String::from_utf8(super::super::tests::INFO.to_vec()).unwrap(),
            };
            let reply = router.dispatch_reported(request, &scope.context()).unwrap();
            if caller == worker::MOONLIGHT {
                assert_eq!(reply.result.unwrap(), r#"{"pointer_percent":80}"#);
                assert_eq!(calls.load(Ordering::Relaxed), 1);
            } else {
                assert!(reply.result.is_err());
                assert_eq!(calls.load(Ordering::Relaxed), 0);
            }
        }
    }
}
