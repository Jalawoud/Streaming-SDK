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

#[test]
fn cross_thread_cancellation_is_scoped_to_one_startup() {
    use std::{
        sync::{Mutex, mpsc},
        time::Duration,
    };
    for method in ["cancel_attempt", "cancel_session", "stop"] {
        let (enter, entered) = mpsc::channel();
        let (ack, stopped) = mpsc::channel();
        let stopped = Mutex::new(stopped);
        let peer = Peer::new(move |op, _| match op {
            "application.launch" => {
                assert_eq!(service("is_cancelled", b"{}")?, b"false");
                assert!(service("cancel_attempt", b"{}").is_err());
                enter.send(()).unwrap();
                stopped
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
                assert_eq!(service("is_cancelled", b"{}")?, b"true");
                // A late success after cancellation must never publish a running application.
                ok(())
            }
            "application.cleanup" => json(()),
            _ => panic!("unexpected callback {op}"),
        });
        let mut owner = open(b"{}", Some(peer)).unwrap();
        let request = br#"{"app_id":7}"#;
        let config = owner.call("prepare_launch", request).unwrap();
        assert!(owner.call("launch", br#"{"app_id":8}"#).is_err());
        let controller = std::thread::spawn(move || {
            let mut stop = open(&config, None).unwrap();
            assert!(open(&config, None).is_err());
            assert!(stop.call("launch", b"{}").is_err());
            entered.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(stop.call(method, b"{}").unwrap(), b"true");
            ack.send(()).unwrap();
        });
        let error = owner.call("launch", request).unwrap_err();
        assert!(error.message.contains("cancelled during"));
        controller.join().unwrap();
        assert!(service("is_cancelled", b"{}").is_err());
        assert!(owner.call("running", b"{}").is_err());
        assert_eq!(owner.call("cleanup", b"{}").unwrap(), b"null");
    }
}

#[test]
fn pre_cancelled_and_retired_tickets_cannot_affect_recovery() {
    let request = br#"{"app_id":7}"#;
    let mut owner = open(
        b"{}",
        Some(Peer::new(|op, _| match op {
            "application.launch" => ok(()),
            "application.cleanup" => json(()),
            _ => panic!("unexpected callback {op}"),
        })),
    )
    .unwrap();
    let config = owner.call("prepare_launch", request).unwrap();
    let mut stop = open(&config, None).unwrap();
    assert_eq!(stop.call("cancel_session", b"{}").unwrap(), b"true");
    assert!(
        owner
            .call("launch", request)
            .unwrap_err()
            .message
            .contains("cancelled before")
    );
    assert!(stop.call("stop", b"{}").is_err());

    let expired = owner.call("prepare_launch", request).unwrap();
    owner.call("cleanup", b"{}").unwrap();
    assert!(open(&expired, None).is_err());
    assert_eq!(owner.call("launch", request).unwrap(), ok(()).unwrap());
    assert_eq!(owner.call("is_cancelled", b"{}").unwrap(), b"false");
}

#[test]
fn a_degraded_status_cannot_confirm_an_application_exit() {
    let mut owner = open(
        b"{}",
        Some(Peer::new(|op, _| match op {
            "application.launch" => ok(()),
            "application.cleanup" => json(()),
            "application.poll_exit" | "application.running" => json(Completion {
                result: Ok::<_, ()>(if op == "application.running" {
                    value!(false)
                } else {
                    value!("Success")
                }),
                decision: warning(op, FailureAction::Degrade),
            }),
            _ => panic!("unexpected callback {op}"),
        })),
    )
    .unwrap();
    owner.call("launch", br#"{"app_id":2}"#).unwrap();
    assert!(owner.call("running", b"{}").is_err());
    assert!(owner.call("poll_exit", b"{}").is_err());
}

#[cfg(windows)]
#[test]
fn activity_readers_are_independent_and_scoped_to_a_single_launch() {
    let peer = Peer::new(|op, _| match op {
        "application.launch" => ok(()),
        "application.cancel_attempt" | "application.cleanup" => json(()),
        _ => panic!("unexpected callback {op}"),
    });
    let mut owner = open(b"{}", Some(peer.clone())).unwrap();
    let reader = |grant| with_shared(&[grant], || open(b"{}", None)).unwrap();
    assert!(owner.share("windows_activity").is_err());
    owner.call("launch", br#"{"app_id":7}"#).unwrap();
    let grants = [owner.share("windows_activity").unwrap()];
    assert!(with_shared(&grants, || open(b"{}", Some(peer))).is_err());
    assert!(with_shared(&grants, || open(br#"{"diagnostics":true}"#, None)).is_err());
    let mut first = reader(grants[0].clone());
    assert_eq!(first.call("windows.generation", b"{}").unwrap(), b"null");
    assert_eq!(first.call("is_cancelled", b"{}").unwrap(), b"false");
    for operation in [
        "windows.connected",
        "windows.limit",
        "cancel_attempt",
        "stop",
        "cleanup",
    ] {
        assert_eq!(first.call(operation, b"{}").unwrap_err().code, 3);
    }
    assert!(first.share("windows_activity").is_err());
    owner.call("windows.connected", b"true").unwrap();
    let second = owner.share("windows_activity").unwrap();
    std::thread::spawn(move || {
        let mut observer = reader(second);
        assert_eq!(observer.call("windows.generation", b"{}").unwrap(), b"1");
    })
    .join()
    .unwrap();
    owner.call("windows.connected", b"false").unwrap();
    owner.call("windows.connected", b"true").unwrap();
    assert_eq!(first.call("windows.generation", b"{}").unwrap(), b"3");

    owner.call("cleanup", b"{}").unwrap();
    owner.call("launch", br#"{"app_id":8}"#).unwrap();
    owner.call("windows.connected", b"true").unwrap();
    let mut current = reader(owner.share("windows_activity").unwrap());
    assert_eq!(first.call("windows.generation", b"{}").unwrap(), b"null");
    assert_eq!(first.call("is_cancelled", b"{}").unwrap(), b"true");
    assert_eq!(
        reader(grants[0].clone())
            .call("windows.generation", b"{}")
            .unwrap(),
        b"null"
    );
    assert_ne!(current.call("windows.generation", b"{}").unwrap(), b"null");
    owner.call("cancel_attempt", b"{}").unwrap();
    assert!(owner.share("windows_activity").is_err());
    assert_eq!(current.call("windows.generation", b"{}").unwrap(), b"null");
    drop(owner);
    assert_eq!(current.call("is_cancelled", b"{}").unwrap(), b"true");
}

#[cfg(windows)]
#[test]
fn connected_generation_advances_and_handles_require_host_registration() {
    let mut owner = open(
        b"{}",
        Some(Peer::new(|op, _| match op {
            "application.launch" => ok(()),
            "application.cleanup" => json(()),
            _ => panic!("unregistered handle reached {op}"),
        })),
    )
    .unwrap();
    owner.call("launch", br#"{"app_id":2}"#).unwrap();
    assert_eq!(owner.call("windows.generation", b"{}").unwrap(), b"null");
    assert_eq!(owner.call("windows.connected", b"true").unwrap(), b"1");
    assert_eq!(owner.call("windows.connected", b"false").unwrap(), b"null");
    assert_eq!(owner.call("windows.connected", b"true").unwrap(), b"3");
    assert!(owner.call("windows.handoff", br#"{"pid":123}"#).is_err());
    assert!(owner.call("windows.handoff", b"{}").is_err());
    assert!(owner.call("windows.limit", b"60000").is_err());
}

#[test]
fn incomplete_discovery_keeps_explanation_and_requires_unique_ids() {
    let attempt = AtomicUsize::new(0);
    let peer = Peer::new(move |op, _| {
        assert_eq!(op, "library.discover");
        let n = attempt.fetch_add(1, Ordering::Relaxed);
        let item =
            value!({"id":"7","name":"Mixer","kind":"Tool","last_played":45,"install_dir":null});
        let entries = if n == 0 {
            value!([item, item])
        } else {
            value!([item])
        };
        json(Completion {
            result: Ok::<_, ()>(value!({"coverage":"Partial", "entries":entries})),
            decision: warning(op, FailureAction::Degrade),
        })
    });
    let mut api = open(b"{}", Some(peer)).unwrap();
    assert!(api.call("discover", b"{}").is_err());
    let reply: Reply<LibrarySnapshot> = parse(&api.call("discover", b"{}").unwrap()).unwrap();
    let snapshot = reply.result.unwrap();
    assert_eq!(snapshot.coverage, LibraryCoverage::Partial);
    assert_eq!(snapshot.entries[0].last_played, Some(45));
    assert_eq!(reply.decision.explanation().unwrap().audit_id, Some(72));
}

#[test]
fn resolve_returns_a_valid_key_only_for_a_registered_contract() {
    let contract = value!({"provider":"studio","feature":"review","client":"core.review","namespace":"review","version":2});
    let config = json(value!({"contract":contract})).unwrap();
    let mut api = open(
        &config,
        Some(Peer::new(|op, _| {
            assert_eq!(op, "launch.resolve");
            json("mix")
        })),
    )
    .unwrap();
    assert_eq!(api.call("identifier", br#""mix""#).unwrap(), b"true");
    assert_eq!(
        api.call("valid", &json(contract).unwrap()).unwrap(),
        b"true"
    );
    assert_eq!(api.call("prefix", b"{}").unwrap(), br#""review-v2""#);
    assert_eq!(api.call("resolve", b"{}").unwrap(), br#""mix""#);
}

#[cfg(windows)]
#[test]
fn failed_handoff_cannot_be_replayed_or_enable_limiting() {
    use std::num::NonZeroUsize;
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let mut owner = open(
        b"{}",
        Some(Peer::new(move |op, _| match op {
            "application.launch" => ok(()),
            "application.cleanup" => json(()),
            "application.windows.handoff" => {
                assert_eq!(view("process", "win32.process")?.0.get(), 4);
                assert_eq!(view("job", "win32.job")?.0.get(), 8);
                seen.fetch_add(1, Ordering::Relaxed);
                Err(Error::failed("acknowledgement lost"))
            }
            _ => panic!("unexpected callback {op}"),
        })),
    )
    .unwrap();
    owner.call("launch", br#"{"app_id":7}"#).unwrap();
    // The failed handoff only inspects opaque views. No OS API is called with these test markers.
    with_test_resource(
        "application.process",
        "win32.process",
        NonZeroUsize::new(4).unwrap(),
        0,
        (),
        || {
            with_test_resource(
                "application.job",
                "win32.job",
                NonZeroUsize::new(8).unwrap(),
                0,
                (),
                || {
                    assert!(owner.call("windows.handoff", b"{}").is_err());
                    assert!(owner.call("windows.handoff", b"{}").is_err());
                },
            )
        },
    );
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert!(view("process", "win32.process").is_err());
    assert!(
        owner
            .call("windows.limit", b"60000")
            .unwrap_err()
            .message
            .contains("handoff required")
    );
}
