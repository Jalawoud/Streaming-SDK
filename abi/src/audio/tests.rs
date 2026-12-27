use super::*;
use host::{
    logging::{FailureAction, Logger, Warning},
    outcome::contract::{self, Effect, Scenario},
};
use std::sync::Mutex;

fn packet() -> Vec<u8> {
    [vec![DATA], 97u64.to_le_bytes().to_vec(), vec![0, 255, 1]].concat()
}

fn endpoint(
    config: &[u8],
    f: impl Fn(&str, &[u8]) -> Result<Vec<u8>> + Send + Sync + 'static,
) -> Box<dyn Endpoint> {
    open(config, Some(Peer::new(f))).ok().unwrap()
}

fn call(endpoint: &mut dyn Endpoint, method: &str, data: &[u8]) -> Vec<u8> {
    endpoint
        .call(method, data)
        .unwrap_or_else(|e| panic!("{method} failed: {}", e.message))
}

#[test]
fn hooks_have_ordered_forwarding_timeout_clamp_and_live_gates() {
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let log = calls.clone();
    let mut endpoint = endpoint(br#"{"hooks":["a","b"]}"#, move |method, input| {
        log.lock().unwrap().push(method.to_string());
        Ok(match method {
            "audio.open" => vec![IDLE],
            "audio.a.before" => [vec![WAIT], 5u64.to_le_bytes().to_vec()].concat(),
            "audio.b.before" => [vec![WAIT], 600u64.to_le_bytes().to_vec()].concat(),
            "audio.next_packet" => {
                assert_eq!(input, 5u64.to_le_bytes());
                packet()
            }
            "audio.b.after" => {
                assert_eq!(input, packet());
                let mut changed = input.to_vec();
                changed[9] = 7;
                changed
            }
            "audio.a.after" | "audio.cleanup" => vec![],
            _ => panic!("{method}"),
        })
    });
    let audio = &mut *endpoint;
    assert!(audio.call("next_packet", &10u64.to_le_bytes()).is_err());
    assert_eq!(call(audio, "open", &[]), [IDLE]);
    assert!(audio.call("open", &[]).is_err());
    assert!(audio.call("next_packet", &[42]).is_err());
    let mut expected = packet();
    expected[9] = 7;
    assert_eq!(call(audio, "next_packet", &10u64.to_le_bytes()), expected);
    call(audio, "set_enabled", br#"{"name":"b","enabled":false}"#);
    assert_eq!(call(audio, "next_packet", &10u64.to_le_bytes()), packet());
    call(audio, "cleanup", &[]);
    assert!(audio.call("cleanup", &[]).is_err());
    drop(endpoint);
    assert_eq!(
        *calls.lock().unwrap(),
        [
            "audio.open",
            "audio.a.before",
            "audio.b.before",
            "audio.next_packet",
            "audio.b.after",
            "audio.a.after",
            "audio.a.before",
            "audio.next_packet",
            "audio.a.after",
            "audio.cleanup"
        ]
    );
}

fn explicit(tag: u8, decision: Decision, tail: &[u8]) -> Vec<u8> {
    let bytes = serde_json::to_vec(&decision).unwrap();
    [
        vec![tag | EXPLICIT],
        (bytes.len() as u32).to_le_bytes().to_vec(),
        bytes,
        tail.to_vec(),
    ]
    .concat()
}

fn changed(action: FailureAction) -> Decision {
    Decision::explained(
        &Logger::new(|_| Err(io::ErrorKind::BrokenPipe.into())),
        Warning::new(
            "Audio provider offline",
            "The device disconnected",
            "The primary packet is unavailable",
        )
        .for_operation("audio.next_packet", action)
        .with_audit_id(42),
    )
}

#[test]
fn outcome_contract_and_lost_diagnostics() {
    use Scenario::*;
    contract::verify(|scenario| {
        let answer = match scenario {
            Fulfilled | Recovery => packet(),
            Idle => vec![IDLE],
            ExplainedFallback => {
                explicit(DATA, changed(FailureAction::UseFallback), &packet()[1..])
            }
            Failed => explicit(FAILED, changed(FailureAction::FailOperation), &[]),
            Unanswered => explicit(DATA, Decision::default(), &packet()[1..]),
            UnexplainedFallback => {
                let d =
                    serde_json::from_str(r#"{"disposition":{"Changed":"UseFallback"}}"#).unwrap();
                explicit(DATA, d, &packet()[1..])
            }
            ContradictoryDisposition => {
                explicit(DATA, changed(FailureAction::FailOperation), &packet()[1..])
            }
        };
        let mut endpoint = endpoint(br#"{"hooks":["observer"]}"#, move |m, _| {
            Ok(match m {
                "audio.open" => vec![IDLE],
                "audio.next_packet" => answer.clone(),
                _ => vec![],
            })
        });
        call(&mut *endpoint, "open", &[]);
        let output = endpoint.call("next_packet", &0u64.to_le_bytes());
        let Ok(bytes) = output else {
            return (Effect::Failed, true);
        };
        let mut decision = Decision::default();
        let result = decode(&bytes, &mut decision);
        if let Some(explanation) = decision.explanation() {
            assert_eq!(explanation.audit_id, Some(42));
        }
        let effect = match result {
            Ok(None) => Effect::Idle,
            Ok(Some(packet)) => {
                assert_eq!(packet.data, [0, 255, 1]);
                if decision.explanation().is_some() {
                    Effect::Fallback
                } else {
                    Effect::Delivered
                }
            }
            Err(_) => {
                assert!(decision.check_result(false).is_ok());
                Effect::Failed
            }
        };
        (effect, false)
    });
}

#[test]
fn recovery_requires_an_explanation_and_cleanup_retires_the_stream() {
    let cleanups = Arc::new(Mutex::new(0));
    let count = cleanups.clone();
    let mut endpoint = endpoint(br#"{"hooks":["replacement"]}"#, move |method, _| {
        Ok(match method {
            "audio.open" => vec![IDLE],
            "audio.next_packet" => explicit(FAILED, changed(FailureAction::FailOperation), &[]),
            "audio.replacement.after" => {
                if *count.lock().unwrap() == 0 {
                    packet()
                } else {
                    explicit(DATA, changed(FailureAction::UseFallback), &packet()[1..])
                }
            }
            "audio.cleanup" => {
                *count.lock().unwrap() += 1;
                br#"{"reason":"device busy","audit_id":17}"#.to_vec()
            }
            _ => vec![],
        })
    });
    let audio = &mut *endpoint;
    call(audio, "open", &[]);
    assert!(audio.call("next_packet", &0u64.to_le_bytes()).is_err());
    let failure: serde_json::Value = serde_json::from_slice(&call(audio, "cleanup", &[])).unwrap();
    assert_eq!(failure["audit_id"], 17);
    call(audio, "open", &[]);
    assert_eq!(
        call(audio, "next_packet", &0u64.to_le_bytes()),
        explicit(DATA, changed(FailureAction::UseFallback), &packet()[1..])
    );
    drop(endpoint);
    assert_eq!(*cleanups.lock().unwrap(), 2);
}

#[test]
fn rejects_malformed_frames_and_changed_sequence_or_size() {
    for reply in [
        vec![],
        vec![IDLE, 0],
        vec![EXPLICIT, 255, 255, 255, 255],
        vec![DATA; 9],
        vec![FAILED],
    ] {
        let mut decision = Decision::default();
        assert!(decode(&reply, &mut decision).is_err());
        assert!(decision.validate().is_err());
    }
    for index in [1, 9] {
        let mut endpoint = endpoint(br#"{"hooks":["edit"]}"#, move |method, _| {
            Ok(match method {
                "audio.open" => vec![IDLE],
                "audio.next_packet" => packet(),
                "audio.edit.after" => {
                    let mut p = packet();
                    if index == 1 {
                        p[index] += 1
                    } else {
                        p.pop();
                    }
                    p
                }
                _ => vec![],
            })
        });
        call(&mut *endpoint, "open", &[]);
        assert!(endpoint.call("next_packet", &1u64.to_le_bytes()).is_err());
    }
}

#[test]
fn payload_edits_preserve_the_inner_fallback_and_receipt() {
    let mut endpoint = endpoint(br#"{"hooks":["edit"]}"#, |method, input| {
        Ok(match method {
            "audio.open" => vec![IDLE],
            "audio.next_packet" => {
                explicit(DATA, changed(FailureAction::UseFallback), &packet()[1..])
            }
            "audio.edit.after" => {
                let mut edited = input.to_vec();
                edited[9] = 7;
                edited
            }
            "audio.edit.before" | "audio.cleanup" => vec![],
            _ => panic!("{method}"),
        })
    });
    call(&mut *endpoint, "open", &[]);
    let mut expected = packet();
    expected[9] = 7;
    assert_eq!(
        call(&mut *endpoint, "next_packet", &0u64.to_le_bytes()),
        explicit(DATA, changed(FailureAction::UseFallback), &expected[1..])
    );
}

#[test]
fn failed_open_never_creates_a_stream_and_replacement_can_skip_capture() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let log = calls.clone();
    let mut endpoint = endpoint(br#"{"hooks":["source","inner"]}"#, move |method, _| {
        let mut log = log.lock().unwrap();
        log.push(method.to_owned());
        Ok(match method {
            "audio.open" if log.len() == 1 => {
                explicit(FAILED, changed(FailureAction::FailOperation), &[])
            }
            "audio.open" => vec![IDLE],
            "audio.source.before" => packet(),
            "audio.cleanup" => br#"{"reason":"bad\nmessage","audit_id":11}"#.to_vec(),
            _ => panic!("unexpected callback {method}"),
        })
    });
    let audio = &mut *endpoint;
    assert_eq!(
        call(audio, "open", &[]),
        explicit(FAILED, changed(FailureAction::FailOperation), &[])
    );
    assert!(audio.call("cleanup", &[]).is_err());
    assert!(audio.call("next_packet", &1u64.to_le_bytes()).is_err());
    call(audio, "open", &[]);
    assert_eq!(call(audio, "next_packet", &1u64.to_le_bytes()), packet());
    let report: serde_json::Value = parse(&call(audio, "cleanup", &[])).unwrap();
    assert_eq!(
        report["reason"],
        CleanupFailure::new("bad\nmessage").reason()
    );
    assert_eq!(report["audit_id"], 11);
    drop(endpoint);
    assert_eq!(
        *calls.lock().unwrap(),
        [
            "audio.open",
            "audio.open",
            "audio.source.before",
            "audio.cleanup"
        ]
    );
}
