use super::*;
use host::{
    logging::{FailureAction, Warning},
    outcome::contract::{self, Effect, Scenario},
};
use serde_json::{Value, json as value};
use std::sync::atomic::{AtomicUsize, Ordering};

fn ok(value: impl Serialize) -> Result<Vec<u8>> {
    json(Completion {
        result: Ok::<_, ()>(value),
        decision: Decision::fulfilled(),
    })
}

fn warning(operation: &str, action: FailureAction) -> Decision {
    Decision::with_explanation(
        Warning::new(
            "Provider unavailable",
            "The library is busy",
            "The host may retry",
        )
        .for_operation(operation, action)
        .with_audit_id(72),
    )
}

#[test]
fn owner_cleans_failed_and_successful_attempt_once() {
    let count = Arc::new(AtomicUsize::new(0));
    let cleaned = count.clone();
    let peer = Peer::new(move |method, input| match method {
        "application.launch" => {
            let r: Value = parse(input)?;
            assert_eq!(r["cancelled"], false);
            if r["app_id"] == 1 {
                json(Completion {
                    result: Err::<(), ()>(()),
                    decision: warning(method, FailureAction::FailOperation),
                })
            } else {
                ok(())
            }
        }
        "application.cleanup" => {
            if cleaned.fetch_add(1, Ordering::Relaxed) == 0 {
                json(value!({"reason":"Application did not exit", "audit_id":13}))
            } else {
                json(())
            }
        }
        "application.running" => ok(false),
        "application.poll_exit" => ok(ApplicationExit::Unsuccessful),
        "application.cancel_attempt" => json(()),
        _ => panic!("unexpected callback {method}"),
    });
    let mut api = open(b"{}", Some(peer)).unwrap();
    let failed: Reply<()> = parse(&api.call("launch", br#"{"app_id":1}"#).unwrap()).unwrap();
    assert!(failed.result.is_err());
    assert_eq!(failed.decision.explanation().unwrap().audit_id, Some(72));
    assert_eq!(api.call("running", b"{}").unwrap_err().code, 1);
    assert!(api.call("launch", br#"{"app_id":2}"#).is_err());
    let warning: CleanupWarning = parse(&api.call("cleanup", b"{}").unwrap()).unwrap();
    assert_eq!(warning.audit_id, Some(13));
    assert_eq!(api.call("cleanup", b"{}").unwrap(), b"null");
    assert_eq!(
        api.call("launch", br#"{"app_id":2}"#).unwrap(),
        ok(()).unwrap()
    );
    assert_eq!(api.call("is_cancelled", b"{}").unwrap(), b"false");
    assert_eq!(api.call("cancel_attempt", b"{}").unwrap(), b"true");
    assert_eq!(api.call("is_cancelled", b"{}").unwrap(), b"true");
    assert_eq!(api.call("running", b"{}").unwrap(), ok(false).unwrap());
    let exit: Reply<Option<ApplicationExit>> =
        parse(&api.call("poll_exit", b"{}").unwrap()).unwrap();
    assert_eq!(exit.result, Ok(Some(ApplicationExit::Unsuccessful)));
    drop(api);
    assert_eq!(count.load(Ordering::Relaxed), 2);
}

#[test]
fn artwork_completions_preserve_decisions_even_if_diagnostics_are_dropped() {
    let mut previous = None;
    contract::verify(|scenario| {
        use Scenario::*;
        let violation = Arc::new(AtomicBool::new(false));
        let reported = violation.clone();
        let peer = Peer::new(move |method, input| {
            if method == "application.diagnostic" {
                let w: Warning = parse(input)?;
                if w.warning.contains("violated") && w.operation == "library.artwork" {
                    reported.store(true, Ordering::Relaxed);
                }
                return Err(Error::failed("dropped diagnostic"));
            }
            assert_eq!(method, "library.artwork");
            let art = Artwork {
                bytes: b"\xff\xd8\xff\xd9".to_vec(),
                mime: ArtworkMime::Jpeg,
            };
            let result = match scenario {
                Failed => Err(()),
                Idle => Ok(None),
                _ => Ok(Some(art)),
            };
            let decision = match scenario {
                Fulfilled | Idle | Recovery => Decision::fulfilled(),
                Failed | ContradictoryDisposition => warning(method, FailureAction::FailOperation),
                ExplainedFallback => warning(method, FailureAction::UseFallback),
                Unanswered => Decision::default(),
                UnexplainedFallback => parse(br#"{"disposition":{"Changed":"UseFallback"}}"#)?,
            };
            json(Completion { result, decision })
        });
        let mut api = open(br#"{"diagnostics":true}"#, Some(peer)).unwrap();
        let output = api.call("artwork", br#"{"id":"8","max_bytes":4}"#);
        let effect = match output {
            Ok(bytes) => {
                let reply: Reply<Option<Artwork>> = parse(&bytes).unwrap();
                if let Some(w) = reply.decision.explanation() {
                    assert_eq!(w.audit_id, Some(72));
                }
                match reply.result {
                    Err(_) => Effect::Failed,
                    Ok(None) => Effect::Idle,
                    Ok(Some(a)) => {
                        assert_eq!(a.bytes, b"\xff\xd8\xff\xd9");
                        if reply.decision.explanation().is_some() {
                            Effect::Fallback
                        } else {
                            Effect::Delivered
                        }
                    }
                }
            }
            Err(_) => Effect::Failed,
        };
        if scenario == Recovery {
            assert_eq!(previous, Some(Effect::Failed));
        }
        previous = Some(effect);
        (effect, violation.load(Ordering::Relaxed))
    });
}

#[test]
fn reject_partial_inventory_reported_complete_and_oversized_artwork() {
    let peer = Peer::new(|method, _| match method {
        "library.discover" => ok(value!({"coverage":"Partial","entries":[]})),
        "library.artwork_with_provenance" => ok(value!({
            "artwork":{"bytes":[255,216,255,217],"mime":"Jpeg"},"provenance":"UserOverride"
        })),
        _ => panic!(),
    });
    let mut api = open(b"{}", Some(peer)).unwrap();
    assert!(api.call("discover", b"{}").is_err());
    assert!(
        api.call("artwork_with_provenance", br#"{"id":"8","max_bytes":3}"#)
            .is_err()
    );
    let reply = api
        .call("artwork_with_provenance", br#"{"id":"8","max_bytes":4}"#)
        .unwrap();
    assert_eq!(
        parse::<Value>(&reply).unwrap()["result"]["Ok"]["provenance"],
        "UserOverride"
    );
}

#[test]
fn local_registration_controls_paths_and_matches() {
    let config = br#"{"contract":{"provider":"studio","feature":"review","client":"core.review","namespace":"review","version":2}}"#;
    let mut api = open(config, Some(Peer::new(|_, _| json("../mix")))).unwrap();
    assert_eq!(api.call("resolve", b"{}").unwrap(), b"null");
    assert_eq!(
        api.call("path", br#"{"key":"../mix","resume":true}"#)
            .unwrap(),
        b"null"
    );
    assert_eq!(
        api.call("path", br#"{"key":"mix","resume":true}"#).unwrap(),
        br#""review-v2/mix/resume""#
    );
    assert_eq!(api.call("matches", br#"{"provider":"studio","id":"review","client":"core.review","version":1,"capability":"mix","key":"mix"}"#).unwrap(), b"false");
    assert_eq!(api.call("matches", br#"{"provider":"studio","id":"review","client":"core.review","version":2,"capability":"mix","key":"mix"}"#).unwrap(), b"true");
}
