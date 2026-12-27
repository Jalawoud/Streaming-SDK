use super::*;
use host::{
    logging::{FailureAction, Logger, Warning},
    outcome::contract::{self, Effect as Observed, Scenario},
};
use std::sync::Mutex;

#[test]
fn nested_scoped_calls_are_single_use_and_cannot_escape() {
    for local in [false, true] {
        let calls = Arc::new(AtomicUsize::new(0));
        let observed_calls = calls.clone();
        let peer = Peer::new(move |method, input| match method {
            "hooks.guard.live" => Ok(vec![1]),
            "hooks.before.input" | "hooks.after.result" => {
                assert!(service("hooks.next", &[]).is_err());
                Ok(vec![])
            }
            "hooks.enter.outer" | "hooks.enter.inner" => {
                assert!(service("unknown", &[]).is_err());
                let mut request = input.to_vec();
                request.push(255);
                assert_eq!(service("hooks.next", &request)?, [0, 7, 255, 255]);
                assert!(service("hooks.next", &[]).is_err());
                Ok(vec![])
            }
            "hooks.provider" => {
                assert!(service("hooks.next", &[]).is_err());
                observed_calls.fetch_add(1, Ordering::Relaxed);
                Ok(data(input))
            }
            _ => panic!("unexpected callback {method}"),
        });
        let config = json(serde_json::json!({"thread_local":local})).unwrap();
        let mut ep = open(&config, Some(peer)).unwrap();
        assert_eq!(ep.call("is_empty", &[]).unwrap(), b"true");
        ep.call(
            "append",
            br#"{"handlers":[
            {"kind":"before","name":"input"},
            {"kind":"push_named","name":"outer","plugin":"graphics"},
            {"kind":"push","name":"inner"},
            {"kind":"after","name":"result"}]}"#,
        )
        .unwrap();
        ep.call("guard", br#""live""#).unwrap();
        let mismatch = json(serde_json::json!({"thread_local":!local})).unwrap();
        assert!(ep.call("append", &mismatch).is_err());
        assert_eq!(ep.call("len", &[]).unwrap(), b"4");
        assert_eq!(ep.call("run", &[7]).unwrap(), data(&[7, 255, 255]));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert!(service("hooks.next", &[]).is_err());
    }
}

#[test]
fn failed_scoped_dispatch_does_not_allow_replay_or_mask_a_bridge_error() {
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let peer = Peer::new(move |method, input| match method {
        "hooks.provider" => {
            calls.fetch_add(1, Ordering::Relaxed);
            if input == b"bad" {
                Err(Error::failed("provider unavailable"))
            } else {
                Ok(data(input))
            }
        }
        "hooks.enter.outer" => {
            let result = service("hooks.next", input);
            assert!(service("hooks.next", input).is_err());
            if input == b"bad" {
                assert!(result.is_err());
            } else {
                result?;
            }
            if input == b"retry" {
                Ok(vec![0])
            } else {
                Ok([vec![1], data(b"processed")].concat())
            }
        }
        _ => panic!("unexpected callback {method}"),
    });
    let mut ep = open(
        br#"{"handlers":[{"kind":"push","name":"outer"}]}"#,
        Some(peer),
    )
    .unwrap();
    assert_eq!(
        ep.call("run", b"bad").unwrap_err().message,
        "provider unavailable"
    );
    assert!(ep.call("run", b"retry").is_err());
    assert_eq!(ep.call("run", b"good").unwrap(), data(b"processed"));
    assert_eq!(count.load(Ordering::Relaxed), 3);
}

fn reply(result: Effect, decision: Decision, data: &[u8]) -> Vec<u8> {
    let mut encoded = json(Completion { result, decision }).unwrap();
    encoded.push(b'\n');
    encoded.extend_from_slice(data);
    encoded
}
fn data(bytes: &[u8]) -> Vec<u8> {
    reply(Effect::Data, Decision::fulfilled(), bytes)
}

fn changed(action: FailureAction) -> Decision {
    Decision::explained(
        &Logger::new(|_| Err(std::io::ErrorKind::BrokenPipe.into())),
        Warning::new(
            "Device offline",
            "Primary unavailable",
            "The primary reply cannot be delivered",
        )
        .for_operation("hooks.provider", action)
        .with_audit_id(27),
    )
}

#[test]
fn nested_order_single_forward_and_replacement() {
    let history = Arc::new(Mutex::new(Vec::new()));
    let seen = history.clone();
    let mut ep=open(br#"{"handlers":[{"kind":"before","name":"inspect"},{"kind":"push_named","plugin":"example","name":"outer"}]}"#,
        Some(Peer::new(move|m,b|{
            seen.lock().unwrap().push(m.to_string());
            Ok(match m{
                "hooks.before.inspect"=>{assert_eq!(b,[0,255]);vec![]}
                "hooks.enter.outer"=>vec![0,9,0,254],
                "hooks.enter.inner"=>{assert_eq!(b,[9,0,254]);vec![]}
                "hooks.provider"=>{assert_eq!(b,[9,0,254]);data(&[4,0])}
                "hooks.leave.inner"=>{assert_eq!(b,[0,4,0]);data(&[7,8])}
                "hooks.after.inspect"=>{assert_eq!(b,[0,7,8]);vec![]}
                "hooks.leave.outer"=>{assert_eq!(b,[0,7,8]);vec![]}
                _=>panic!("{m}")
            })
        }))).unwrap();
    ep.call(
        "append",
        br#"{"handlers":[{"kind":"after","name":"inspect"},{"kind":"push","name":"inner"}]}"#,
    )
    .unwrap();
    assert_eq!(ep.call("run", &[0, 255]).unwrap(), data(&[7, 8]));
    assert_eq!(
        *history.lock().unwrap(),
        [
            "hooks.before.inspect",
            "hooks.enter.outer",
            "hooks.enter.inner",
            "hooks.provider",
            "hooks.leave.inner",
            "hooks.after.inspect",
            "hooks.leave.outer"
        ]
    );
    let mut replacement = open(
        br#"{"handlers":[{"kind":"push","name":"local"}]}"#,
        Some(Peer::new(|m, _| {
            assert_eq!(m, "hooks.enter.local");
            Ok([vec![1], data(b"cached")].concat())
        })),
    )
    .unwrap();
    assert_eq!(replacement.call("run", &[]).unwrap(), data(b"cached"));
}

#[test]
fn composed_guards_are_live_and_observers_never_replace() {
    let mut ep = open(
        b"{}",
        Some(Peer::new(|m, _| match m {
            "hooks.guard.allowed" => Ok(vec![1]),
            "hooks.guard.revoked" => Ok(vec![0]),
            "hooks.guard.broken" => Err(Error::failed("callback unavailable")),
            "hooks.before.lost" => Ok(vec![1]),
            "hooks.provider" => Ok(data(b"delivered")),
            _ => panic!("withdrawn or unknown handler {m}"),
        })),
    )
    .unwrap();
    assert_eq!(ep.call("is_empty", &[]).unwrap(), b"true");
    ep.call(
        "append",
        br#"{"handlers":[{"kind":"push","name":"disabled"}],"guard":"allowed"}"#,
    )
    .unwrap();
    ep.call("guard", br#""revoked""#).unwrap();
    ep.call(
        "append",
        br#"{"handlers":[{"kind":"push","name":"off"}],"guard":"broken"}"#,
    )
    .unwrap();
    ep.call(
        "append",
        br#"{"handlers":[{"kind":"before","name":"lost"}]}"#,
    )
    .unwrap();
    assert!(ep.call("guard", b"not JSON").is_err());
    assert!(
        ep.call(
            "append",
            br#"{"handlers":[{"kind":"before","name":"ok"},{"kind":"after","name":""}]}"#
        )
        .is_err()
    );
    assert_eq!(ep.call("len", &[]).unwrap(), b"3");
    assert_eq!(ep.call("run", &[]).unwrap(), data(b"delivered"));
    assert_eq!(ep.call("lost", &[]).unwrap(), b"2");
}

#[test]
fn outcomes_survive_lost_diagnostics_and_transparent_forwarding() {
    use Scenario::*;
    contract::verify(|scenario| {
        let answer = match scenario {
            Fulfilled | Recovery => data(&[0, 255]),
            Idle => reply(Effect::Idle, Decision::fulfilled(), &[]),
            Failed => reply(Effect::Failed, changed(FailureAction::FailOperation), &[]),
            ExplainedFallback => {
                reply(Effect::Data, changed(FailureAction::UseFallback), &[0, 255])
            }
            Unanswered => reply(Effect::Data, Decision::default(), &[]),
            UnexplainedFallback => reply(
                Effect::Data,
                parse(br#"{"disposition":{"Changed":"UseFallback"}}"#).unwrap(),
                &[],
            ),
            ContradictoryDisposition => {
                reply(Effect::Data, changed(FailureAction::FailOperation), &[])
            }
        };
        let mut ep = open(
            br#"{"handlers":[{"kind":"push","name":"monitor"}]}"#,
            Some(Peer::new(move |m, _| {
                if m == "hooks.provider" {
                    Ok(answer.clone())
                } else {
                    Ok(vec![])
                }
            })),
        )
        .unwrap();
        let Ok(response) = ep.call("run", &[]) else {
            return (Observed::Failed, true);
        };
        let mut decision = Decision::default();
        let (result, bytes) = completion(&response, &mut decision).unwrap();
        if let Some(w) = decision.explanation() {
            assert_eq!(w.audit_id, Some(27));
        }
        let effect = match result {
            Effect::Idle => Observed::Idle,
            Effect::Failed => Observed::Failed,
            Effect::Data => {
                assert_eq!(bytes, [0, 255]);
                if decision.explanation().is_some() {
                    Observed::Fallback
                } else {
                    Observed::Delivered
                }
            }
        };
        (effect, false)
    });
}

#[test]
fn recovery_requires_fallback_decision() {
    for explicit in [false, true] {
        let mut ep = open(
            br#"{"handlers":[{"kind":"push","name":"recover"}]}"#,
            Some(Peer::new(move |m, b| {
                Ok(match m {
                    "hooks.enter.recover" => vec![],
                    "hooks.provider" => {
                        reply(Effect::Failed, changed(FailureAction::FailOperation), &[])
                    }
                    "hooks.leave.recover" => {
                        assert_eq!(b, [2]);
                        reply(
                            Effect::Data,
                            if explicit {
                                changed(FailureAction::UseFallback)
                            } else {
                                Decision::fulfilled()
                            },
                            b"secondary",
                        )
                    }
                    _ => panic!("{m}"),
                })
            })),
        )
        .unwrap();
        let out = ep.call("run", &[]);
        if explicit {
            assert!(out.unwrap().ends_with(b"secondary"))
        } else {
            assert!(out.is_err())
        }
    }
}
