//! One operator-assigned target. Every attempted mutation schedules restoration.
use super::*;
use host::{
    interfaces::InterfaceError,
    lifecycle::{CleanupFailure, ProviderContext, ResourceReuse},
    logging::{FailureAction, Warning},
    outcome::{Completion, Decision},
};

pub(super) fn install(
    graph: &mut SessionInterfaces,
    peer: Option<&Peer>,
    input: &[u8],
) -> Result<()> {
    let peer = peer
        .ok_or_else(|| Error::invalid("display callback missing"))?
        .clone();
    let (provider, resource): (String, String) = parse(input)?;
    let target = json((&provider, &resource))?;
    let key = resource.clone();
    graph
        .register_display_adapter(&provider, &resource, move |ctx, cancelled, decision| {
            prepare(&peer, &key, &target, ctx, cancelled, decision)
        })
        .map_err(Error::failed)
}

fn prepare(
    peer: &Peer,
    key: &str,
    target: &[u8],
    ctx: &ProviderContext,
    cancelled: &dyn Fn() -> bool,
    decision: &mut Decision,
) -> std::result::Result<(), InterfaceError> {
    let fail = |decision: &mut Decision, reason: &str| {
        *decision = Decision::explained(
            ctx.logger(),
            Warning::new(
                "Could not prepare the assigned display",
                reason,
                "The worker receives no display lease",
            )
            .for_operation("display.prepare", FailureAction::FailOperation),
        );
        InterfaceError::ProviderFailed
    };
    ctx.reserve(ResourceReuse::AfterRelease(key.to_owned()))
        .map_err(|err| fail(decision, &err.to_string()))?;
    if cancelled() {
        return Err(fail(decision, "The display request expired"));
    }
    let cleanup = peer.clone();
    let bytes = target.to_vec();
    ctx.defer_cleanup(move || {
        cleanup
            .invoke("display.restore", &bytes)
            .and_then(|b| parse::<()>(&b))
            .map_err(|_| CleanupFailure::new("The provider did not confirm display restoration"))
    });
    let report: Completion<std::result::Result<(), InterfaceError>> = peer
        .invoke("display.prepare", target)
        .and_then(|b| parse(&b))
        .map_err(|_| {
            fail(
                decision,
                "The provider did not confirm the display operation",
            )
        })?;
    report
        .decision
        .check_result(report.result.is_ok())
        .map_err(|e| fail(decision, e))?;
    if let Some(warning) = report.decision.explanation() {
        let _ = ctx.logger().record_warning(warning.clone());
    }
    if report.result.is_ok() && cancelled() {
        return Err(fail(
            decision,
            "The display request expired during preparation",
        ));
    }
    *decision = report.decision;
    report.result
}

#[test]
fn unconfirmed_prepare_also_restores_before_reuse() {
    use host::{lifecycle::ProviderScope, logging::Logger};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let counter = Arc::new(AtomicUsize::new(0));
    let seen = counter.clone();
    let peer = Peer::new(move |m, _| {
        let n = seen.fetch_add(1, Ordering::SeqCst);
        match m {
            "display.prepare" if n == 0 => json(()),
            "display.prepare" => {
                json(object!({"decision":{"disposition":"Fulfilled"},"result":{"Ok":null}}))
            }
            "display.restore" => json(()),
            _ => Err(Error::unsupported()),
        }
    });
    for i in 0..2 {
        let mut scope =
            ProviderScope::new(Logger::new(|_| Err(std::io::ErrorKind::BrokenPipe.into())));
        let completion = Completion::run(|decision| {
            prepare(
                &peer,
                "broker.test.display",
                b"[]",
                &scope.context(),
                &|| false,
                decision,
            )
        });
        assert_eq!(completion.result.is_ok(), i == 1);
        completion
            .decision
            .check_result(completion.result.is_ok())
            .unwrap();
        scope.finish();
        assert_eq!(counter.load(Ordering::SeqCst), 2 * (i + 1));
    }
}
