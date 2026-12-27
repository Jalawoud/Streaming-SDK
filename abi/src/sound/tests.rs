use super::*;
use host::{
    logging::{FailureAction, Warning},
    outcome::contract::{self, Effect, InvalidEffects, Scenario},
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

fn endpoint(
    f: impl Fn(&str, &[u8]) -> Result<Vec<u8>> + Send + Sync + 'static,
) -> Box<dyn Endpoint> {
    open(b"{}", Some(Peer::new(f))).unwrap()
}

#[test]
fn checked_stream_preserves_observed_packets_and_audit_when_logging_fails() {
    use Scenario::*;
    contract::verify_with_invalid_effects(
        InvalidEffects {
            unanswered: Effect::Delivered,
            unexplained_fallback: Effect::Delivered,
            contradictory_disposition: Effect::Delivered,
        },
        |scenario| {
            let warned = Arc::new(AtomicBool::new(false));
            let observed = warned.clone();
            let mut stream = endpoint(move |method, input| match method {
                "audio.open" => Ok(vec![0]),
                "audio.cleanup" => Ok(vec![]),
                "audio.next_packet" => {
                    assert_eq!(input, 51u64.to_le_bytes());
                    let changed = |action| {
                        Decision::with_explanation(
                            Warning::new(
                                "Audio unavailable",
                                "Output disconnected",
                                "The original packet was lost",
                            )
                            .for_operation("audio.capture", action)
                            .with_audit_id(73),
                        )
                    };
                    let decision = match scenario {
                        Fulfilled | Idle | Recovery => Decision::fulfilled(),
                        ExplainedFallback => changed(FailureAction::UseFallback),
                        Failed | ContradictoryDisposition => changed(FailureAction::FailOperation),
                        Unanswered => Decision::default(),
                        UnexplainedFallback => {
                            parse(br#"{"disposition":{"Changed":"UseFallback"}}"#)?
                        }
                    };
                    let tag = match scenario {
                        Idle => 0,
                        Failed => 2,
                        _ => 1,
                    };
                    let data = json(decision)?;
                    let mut frame = vec![0x80 | tag];
                    frame.extend_from_slice(&(data.len() as u32).to_le_bytes());
                    frame.extend_from_slice(&data);
                    if tag == 1 {
                        frame.extend_from_slice(&42u64.to_le_bytes());
                        frame.extend_from_slice(&[0xf8, 0xff, 0xfe]);
                    }
                    Ok(frame)
                }
                "sound.diagnostic" => {
                    let warning: Warning = parse(input)?;
                    if warning.operation == "audio.capture" {
                        observed.store(true, Ordering::Relaxed);
                    }
                    Err(Error::failed("log lost"))
                }
                _ => panic!("{method}"),
            });
            assert_eq!(stream.call("checked.open", &[]).unwrap(), [0]);
            let output = stream.call("next_packet", &51u64.to_le_bytes()).unwrap();
            let mut outcome = Decision::default();
            let packet = audio::decode_observed(&output, &mut outcome);
            if matches!(
                scenario,
                ExplainedFallback | Failed | ContradictoryDisposition
            ) {
                assert_eq!(outcome.explanation().unwrap().audit_id, Some(73));
            }
            let effect = match packet {
                Ok(None) => Effect::Idle,
                Err(_) => Effect::Failed,
                Ok(Some(p)) => {
                    assert_eq!(p.sequence, 42);
                    assert_eq!(p.data, [0xf8, 0xff, 0xfe]);
                    if scenario == ExplainedFallback {
                        Effect::Fallback
                    } else {
                        Effect::Delivered
                    }
                }
            };
            (effect, warned.load(Ordering::Relaxed))
        },
    );
}

#[test]
fn callback_source_is_retired_once_per_open_and_can_recover() {
    let released = Arc::new(AtomicUsize::new(0));
    let count = released.clone();
    let reads = AtomicUsize::new(0);
    let mut stream = endpoint(move |method, _| match method {
        "audio.open" => Ok(vec![0]),
        "audio.next_packet" if reads.fetch_add(1, Ordering::Relaxed) == 0 => Ok(vec![1, 0]),
        "audio.next_packet" => Ok(vec![0]),
        "audio.cleanup" => {
            count.fetch_add(1, Ordering::Relaxed);
            Ok(br#"{"reason":"pending release","audit_id":86}"#.to_vec())
        }
        "sound.diagnostic" => Ok(vec![]),
        _ => panic!("{method}"),
    });
    let wait = 0u64.to_le_bytes();
    assert!(stream.call("next_packet", &wait).is_err());
    stream.call("checked.open", &[]).unwrap();
    assert!(stream.call("checked.open", &[]).is_err());
    assert!(stream.call("next_packet", &[0]).is_err());
    assert!(stream.call("next_packet", &wait).is_err());
    assert_eq!(stream.call("next_packet", &wait).unwrap(), [0]);
    let report: serde_json::Value = parse(&stream.call("cleanup", &[]).unwrap()).unwrap();
    assert_eq!(report["audit_id"], 86);
    assert!(stream.call("cleanup", &[]).is_err());
    stream.call("checked.open", &[]).unwrap();
    drop(stream);
    assert_eq!(released.load(Ordering::Relaxed), 2);
}

#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
#[test]
fn stereo_effect_withdrawal_is_permanent_for_this_lease() {
    let plan = br#"{"left_percent":50,"right_percent":100}"#;
    let calls = Arc::new(AtomicUsize::new(0));
    let checked = calls.clone();
    let warnings = Arc::new(AtomicUsize::new(0));
    let seen = warnings.clone();
    let mut stream = endpoint(move |method, input| match method {
        "sound.plan_active" => {
            assert_eq!(input, plan);
            json(checked.fetch_add(1, Ordering::Relaxed) != 1)
        }
        "sound.diagnostic" => {
            seen.fetch_add(1, Ordering::Relaxed);
            Err(Error::failed("diagnostic dropped"))
        }
        _ => panic!("{method}"),
    });
    assert!(
        stream
            .call(
                "processing.open",
                br#"{"left_percent":101,"right_percent":0}"#
            )
            .is_err()
    );
    stream.call("processing.open", plan).unwrap();
    assert!(stream.call("processing.apply", &[1, 2]).is_err());
    let pcm = [0, 128, 255, 127, 255, 127, 0, 128];
    let attenuated = [0, 192, 255, 127, 255, 63, 0, 128];
    assert_eq!(stream.call("processing.apply", &pcm).unwrap(), attenuated);
    for _ in 0..3 {
        assert_eq!(stream.call("processing.apply", &pcm).unwrap(), pcm);
    }
    assert_eq!(warnings.load(Ordering::Relaxed), 1);
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    stream.call("cleanup", &[]).unwrap();
    stream.call("processing.open", plan).unwrap();
    assert_eq!(stream.call("processing.apply", &pcm).unwrap(), attenuated);
}

#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
#[test]
fn only_the_host_selects_an_output_and_denial_preserves_the_receipt() {
    assert!(open(b"{}", None).is_err());
    let mut stream = endpoint(|method, input| match method {
        "sound.authorize" => {
            let request: serde_json::Value = parse(input)?;
            assert_eq!(request["duration_ms"], 5);
            assert_eq!(request["platform"], std::env::consts::OS);
            assert!(request.get("sink").is_none());
            Ok(br#"{"status":"denied","reason":"No session grant","audit_id":35}"#.to_vec())
        }
        "sound.diagnostic" => Err(Error::failed("lost")),
        _ => panic!("{method}"),
    });
    assert!(
        stream
            .call("desktop.open", br#"{"duration_ms":5,"sink":"mic"}"#)
            .is_err()
    );
    assert!(
        stream
            .call("desktop.open", br#"{"duration_ms":99}"#)
            .is_err()
    );
    let reply = stream
        .call("desktop.open", br#"{"duration_ms":5}"#)
        .unwrap();
    assert_eq!(reply[0], 0x82);
    let decision: Decision = parse(&reply[5..]).unwrap();
    assert_eq!(decision.explanation().unwrap().audit_id, Some(35));
    assert!(stream.call("cleanup", &[]).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn linux_rejects_invalid_sink_before_loading_opus_or_launching_capture() {
    let mut stream = endpoint(|method, _| match method {
        "sound.authorize" => {
            Ok(br#"{"status":"approved","source":{"sink":"invalid/name"}}"#.to_vec())
        }
        "sound.diagnostic" => Ok(vec![]),
        _ => panic!("{method}"),
    });
    for request in [
        br#"{"duration_ms":5}"#.as_slice(),
        br#"{"duration_ms":10,"plan":{"left_percent":50,"right_percent":0}}"#,
    ] {
        let reply = stream.call("desktop.open", request).unwrap();
        assert_eq!(reply[0], 0x82);
        parse::<Decision>(&reply[5..])
            .unwrap()
            .check_result(false)
            .unwrap();
        assert!(stream.call("cleanup", &[]).is_err());
    }
}

#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
#[test]
fn retired_capture_never_asks_the_next_session_to_approve_its_effect() {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let peer = Peer::new(move |_, _| {
        seen.fetch_add(1, Ordering::Relaxed);
        json(true)
    });
    let logger = Logger::new(|_| Ok(()));
    let scope = ProviderScope::new(logger.clone());
    let mut effect = desktop::effect(
        &peer,
        &logger,
        host::session::processing::AudioPlan::new(0, 0).unwrap(),
        scope.context().cancellation(),
    )
    .unwrap();
    scope.stop_handle().cancel();
    let mut pcm = [[123, 456]];
    effect.apply(&mut pcm);
    assert_eq!(pcm, [[123, 456]]);
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
#[test]
fn capture_does_not_infer_default_output_from_an_incomplete_grant() {
    for reply in [
        b"{}".as_slice(),
        br#"{"status":"approved"}"#,
        br#"{"status":"approved","source":{"device":"abc"}}"#,
    ] {
        let mut stream = endpoint(move |method, _| {
            assert_eq!(method, "sound.authorize");
            Ok(reply.to_vec())
        });
        assert!(
            stream
                .call("desktop.open", br#"{"duration_ms":5}"#)
                .is_err()
        );
        assert!(stream.call("cleanup", &[]).is_err());
    }
}
