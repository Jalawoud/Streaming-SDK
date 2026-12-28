use super::*;
use host::encoder::{Codec, EncoderCandidate, EncoderResult, FrameKind, FrameRate, PixelFormat};
use host::outcome::Decision as Outcome;

mod managed;

fn request() -> Vec<u8> {
    json(object!({"config":EncoderConfig::new(
        Codec::H264,128,96,FrameRate { numerator:60,denominator:1 },
        2_000_000,FrameKind::Cpu(PixelFormat::Rgba8),
    )}))
    .unwrap()
}

fn get(e: &mut dyn Endpoint, m: &str) -> Value {
    parse(&e.call(m, b"null").unwrap()).unwrap()
}

#[test]
fn failed_attempt_is_audited_and_only_complete_inventory_rejects() {
    for pending in [false, true] {
        let mut registry = open(
            &json(object!({"pending_alternative":pending})).unwrap(),
            None,
        )
        .unwrap();
        let e = &mut *registry;
        assert_eq!(e.call("qualifies_offer", &request()).unwrap(), b"false");
        assert_eq!(get(e, "audit"), object!([]));
        assert!(e.call("start", &request()).is_err());
        let failure = get(e, "failure");
        assert_eq!(failure["reason"], "ENCODER_NO_VIABLE_BACKEND");
        let audit = get(e, "audit");
        let entry = audit.as_array().unwrap().last().unwrap();
        let enforcement = get(e, "enforcement");
        if pending {
            assert!(enforcement.is_null());
            assert_eq!(entry["decision"], "NeedsEvidence");
        } else {
            assert_eq!(entry["decision"], "Reject");
            assert_eq!(entry["audit_id"], enforcement["audit_id"]);
            assert_eq!(entry["target"], enforcement["target"]);
        }
    }
}

fn finish(e: &mut dyn Endpoint) -> Vec<u8> {
    let started = std::time::Instant::now();
    loop {
        match e.call("finish", &[]) {
            Ok(value) => return value,
            Err(error) => assert_eq!(error.code, 4),
        }
        assert!(started.elapsed().as_secs() < 5);
        std::thread::yield_now();
    }
}

#[test]
fn negotiated_control_and_async_output() {
    let peer = Peer::new(|m, _| match m.strip_prefix("registry.acme.").unwrap() {
        "encoder.enumerate" => json(EncoderResult::Ok(vec![EncoderCandidate {
            id: "software".into(),
            name: "Test".into(),
            hardware: false,
            codecs: vec![Codec::H264],
            inputs: vec![FrameKind::Cpu(PixelFormat::Rgba8)],
        }])),
        "encoder.probe" | "encoder.open" | "encoder.cleanup" => json(EncoderResult::Ok(())),
        "encoder.control" => json(Completion {
            result: EncoderResult::Ok(ControlResult::Applied),
            decision: Outcome::fulfilled(),
        }),
        "encoder.poll" => media::encode_output(Ok(DrainResult::Pending)),
        "encoder.drain" => media::encode_output(Ok(DrainResult::Complete)),
        _ => Err(Error::unsupported()),
    });
    let mut registry = open(
        br#"{"providers":["acme"],"order":["acme/software"]}"#,
        Some(peer),
    )
    .unwrap();
    let e = &mut *registry;
    assert_eq!(e.call("qualifies_offer", &request()).unwrap(), b"true");
    let admission: Value = parse(&e.call("start", &request()).unwrap()).unwrap();
    assert_eq!(get(e, "selected"), "acme/software");
    assert_ne!(get(e, "activate"), admission);
    assert!(e.call("activate", &[]).is_err());
    e.call("request_control", br#""RequestKeyframe""#).unwrap();
    assert_eq!(e.call("poll", &[]).unwrap_err().code, 4);
    let result: Value = parse(&finish(e)).unwrap();
    assert_eq!(result["result"]["Ok"], "Applied");
    assert_eq!(result["decision"]["disposition"], "Fulfilled");
    e.call("request_output", &[]).unwrap();
    assert!(finish(e).is_empty());
    e.call("request_drain", &[]).unwrap();
    assert_eq!(finish(e), b"\"Complete\"\n");
    assert!(get(e, "enforcement").is_null());
}

#[cfg(feature = "streaming-host-encode")]
#[test]
#[ignore = "requires FFmpeg built with libx264"]
fn host_registry_returns_real_h264_units() {
    let mut registry = open(br#"{"ffmpeg":true}"#, None).unwrap();
    let mut r: Value = parse(&request()).unwrap();
    r["selection"] = object!({"Require":"ffmpeg/software"});
    registry.call("start", &json(r).unwrap()).unwrap();
    let mut packet=br#"{"Cpu":{"width":128,"height":96,"format":"Rgba8","sequence":71,"timestamp_ns":1000,"planes":[{"offset":0,"stride":512}]}}"#.to_vec();
    packet.push(b'\n');
    packet.extend((0..128 * 96 * 4).map(|n| n as u8));
    let mut bytes = registry.call("encode", &packet).unwrap();
    let start = std::time::Instant::now();
    while bytes.is_empty() {
        assert!(start.elapsed().as_secs() < 5);
        bytes = registry.call("poll", &[]).unwrap();
    }
    assert_eq!(
        u64::from_le_bytes(bytes[..8].try_into().unwrap()) as usize,
        bytes.len() - 8
    );
    let DrainResult::Output(unit) = media::decode_output(&bytes[8..]).unwrap() else {
        panic!()
    };
    assert!(unit.keyframe && !unit.bytes.is_empty());
    assert_eq!(unit.sequence, 71);
}

fn catalog() -> Result<Vec<u8>> {
    json(EncoderResult::Ok(vec![EncoderCandidate {
        id: "software".into(),
        name: "Host".into(),
        hardware: false,
        codecs: vec![Codec::H264],
        inputs: vec![FrameKind::Cpu(PixelFormat::Rgba8)],
    }]))
}

fn picture() -> Vec<u8> {
    let mut packet=br#"{"Cpu":{"width":128,"height":96,"format":"Rgba8","sequence":71,"timestamp_ns":1000,"planes":[{"offset":0,"stride":512}]}}"#.to_vec();
    packet.push(b'\n');
    packet.extend((0..128 * 96 * 4).map(|n| n as u8));
    packet
}

#[test]
fn builtin_matrix_and_dynamic_ceiling_do_not_grant_conversion_to_configured_packages() {
    use host::session::ColorMatrix;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let mut r: Value = parse(&request()).unwrap();
    let mut config: EncoderConfig = parse(&json(&r["config"]).unwrap()).unwrap();
    ColorMatrix::IDENTITY.write_tuning(&mut config.tuning);
    r["config"] = object!(config);
    for builtin in [true, false] {
        let observed = Arc::new(AtomicUsize::new(0));
        let seen = observed.clone();
        let peer = Peer::new(move |method, input| match method {
            "registry.color" => {
                assert_eq!(parse::<Value>(input)?["route"], "color/software");
                seen.fetch_add(1, Ordering::Relaxed);
                json(true)
            }
            "registry.color.encoder.enumerate" => catalog(),
            "registry.color.encoder.probe" => {
                let data: Value = parse(input)?;
                let config: EncoderConfig = parse(&json(&data["config"])?)?;
                assert_eq!(config.bitrate_bps, 1_000_000);
                assert_eq!(ColorMatrix::from_tuning(&config.tuning).is_some(), builtin);
                json(EncoderResult::Ok(()))
            }
            "registry.color.encoder.cleanup" => json(EncoderResult::Ok(())),
            _ => Err(Error::unsupported()),
        });
        let mut config =
            object!({"color_predicate":true,"ceiling_provider":"color","ceiling_bps":1_000_000});
        config[if builtin { "builtins" } else { "configured" }] = object!(["color"]);
        let mut e = open(&json(config).unwrap(), Some(peer)).unwrap();
        assert_eq!(
            e.call("qualifies_offer", &json(&r).unwrap()).unwrap(),
            b"true"
        );
        assert_eq!(observed.load(Ordering::Relaxed), usize::from(builtin));
    }
}

#[test]
fn hook_factory_and_assessment_follow_bound_request() {
    use std::sync::Mutex;
    let names = Arc::new(Mutex::new(Vec::new()));
    let recorded = names.clone();
    let peer = Peer::new(move |method, _input| {
        recorded.lock().unwrap().push(method.to_owned());
        match method {
            "registry.pipe.encoder.enumerate" => catalog(),
            "registry.pipe.encoder.probe"
            | "registry.pipe.encoder.open"
            | "registry.pipe.encoder.cleanup" => json(EncoderResult::Ok(())),
            "registry.hooks.open" => json(["outer", "inner"]),
            "registry.hooks.close" => json(()),
            "registry.hook.outer.before" | "registry.hook.outer.after" => Ok(vec![]),
            "registry.hook.inner.before" => Ok(b"\x02{\"disposition\":\"Fulfilled\"}\n".to_vec()),
            _ => Err(Error::unsupported()),
        }
    });
    let mut e = open(br#"{"providers":["pipe"],"hook_factory":true}"#, Some(peer)).unwrap();
    let request_id: Value = parse(&e.call("start", &request()).unwrap()).unwrap();
    assert!(e.call("encode", &picture()).unwrap().is_empty());
    let proof=br#"{"condition":{"reason":"ENCODER_NO_VIABLE_BACKEND"},"evidence":{"fallbacks":{"complete":false,"candidates":[]}}}"#;
    let receipt: Value = parse(&e.call("assess_target", proof).unwrap()).unwrap();
    assert_eq!(receipt["decision"], "NeedsEvidence");
    let audit = get(&mut *e, "audit");
    assert_eq!(audit[0]["target"], request_id);
    assert_eq!(audit[0]["audit_id"], receipt["audit_id"]);
    assert!(get(&mut *e, "enforcement").is_null());
    let session = get(&mut *e, "activate");
    e.call("assess_target", proof).unwrap();
    assert_eq!(get(&mut *e, "audit")[1]["target"], session);
    drop(e);
    let log = names.lock().unwrap();
    let ordered = log
        .iter()
        .filter(|x| x.starts_with("registry.hook."))
        .map(String::as_str)
        .collect::<Vec<_>>();
    assert_eq!(
        ordered,
        [
            "registry.hook.outer.before",
            "registry.hook.inner.before",
            "registry.hook.outer.after"
        ]
    );
}

#[test]
fn changed_results_require_diagnostics_even_when_sink_is_unavailable() {
    use host::{
        lifecycle::ProviderScope,
        logging::{FailureAction, Warning},
        outcome::contract::{self, Effect, Scenario},
    };
    use std::sync::atomic::{AtomicBool, Ordering};
    let config: EncoderConfig =
        parse(&json(&parse::<Value>(&request()).unwrap()["config"]).unwrap()).unwrap();
    contract::verify(|scenario| {
        let violation = Arc::new(AtomicBool::new(false));
        let rejected = violation.clone();
        let peer = Peer::new(move |method, input| {
            use Scenario::*;
            match method {
                "registry.hooks.open" => json(["test"]),
                "registry.hooks.close" => json(()),
                "registry.diagnostic" => {
                    let event: Value = parse(input)?;
                    if event["record"]["warning"] == "Encoder hook unavailable" {
                        rejected.store(true, Ordering::Relaxed);
                    }
                    Err(Error::failed("sink unavailable"))
                }
                "registry.hook.test.before" => {
                    let decision = match scenario {
                        Unanswered => Outcome::default(),
                        Failed | ContradictoryDisposition | ExplainedFallback => {
                            Outcome::with_explanation(
                                Warning::new(
                                    "Changed output",
                                    "No primary path",
                                    "The caller observes the replacement outcome",
                                )
                                .for_operation(
                                    "encoder.hook",
                                    if matches!(scenario, ExplainedFallback) {
                                        FailureAction::UseFallback
                                    } else {
                                        FailureAction::FailOperation
                                    },
                                )
                                .with_audit_id(48),
                            )
                        }
                        UnexplainedFallback => {
                            return Ok(
                                b"\x02{\"disposition\":{\"Changed\":\"UseFallback\"}}\n".to_vec()
                            );
                        }
                        _ => Outcome::fulfilled(),
                    };
                    let mut packet = vec![2];
                    packet.extend(json(decision)?);
                    packet.push(b'\n');
                    if matches!(
                        scenario,
                        Fulfilled | ExplainedFallback | Recovery | ContradictoryDisposition
                    ) {
                        packet.extend(units(vec![AccessUnit {
                            bytes: vec![1, 2, 3],
                            sequence: 71,
                            timestamp_ns: 1000,
                            keyframe: true,
                            after_reference_invalidation: false,
                            pyrowave: None,
                        }])?);
                    }
                    Ok(packet)
                }
                _ => Err(Error::unsupported()),
            }
        });
        let scope = ProviderScope::new(logger(&Some(peer.clone()), "test"));
        let mut hooks =
            hooks::prepare(peer, &scope.context(), &config, Default::default()).unwrap();
        let mut d = Outcome::default();
        let result = hooks.run(
            media::decode_frame(&picture()).unwrap(),
            &mut d,
            host::stream::frame_observation,
            |_, _| panic!(),
        );
        d.check_result(result.is_ok()).unwrap();
        if matches!(scenario, Scenario::ExplainedFallback | Scenario::Failed) {
            assert_eq!(d.explanation().unwrap().audit_id, Some(48));
        }
        let effect = match result {
            Err(_) => Effect::Failed,
            Ok(None) => Effect::Idle,
            Ok(Some(units)) => {
                assert_eq!(units[0].bytes, [1, 2, 3]);
                if d.explanation().is_some() {
                    Effect::Fallback
                } else {
                    Effect::Delivered
                }
            }
        };
        (effect, violation.load(Ordering::Relaxed))
    });
}

#[test]
fn rejected_factory_releases_partial_state_and_resource_validation_precedes_admission() {
    use std::sync::mpsc;
    use std::time::Duration;
    let (retired, closed) = mpsc::channel();
    let peer = Peer::new(move |method, _| match method {
        "registry.partial.encoder.enumerate" => catalog(),
        "registry.partial.encoder.probe"
        | "registry.partial.encoder.open"
        | "registry.partial.encoder.cleanup" => json(EncoderResult::Ok(())),
        "registry.hooks.open" => {
            assert_eq!(service("worker.cancelled", b"")?, b"false");
            service(
                "worker.reserve",
                br#"{"after_release":"registry.setup.test"}"#,
            )?;
            service("worker.defer_cleanup", br#""registry.setup.test""#)?;
            json(["repeated", "repeated"])
        }
        "worker.cleanup" | "registry.hooks.close" => {
            assert!(service("worker.cancelled", b"").is_err());
            retired.send(method.to_owned()).unwrap();
            json(())
        }
        _ => Err(Error::unsupported()),
    });
    let mut missing = open(br#"{"providers":["partial"],"hook_factory":true,"hook_resources":{"input":"d3d11.texture"}}"#,Some(peer.clone())).unwrap();
    assert_eq!(missing.call("start", &request()).unwrap_err().code, 1);
    assert_eq!(get(&mut *missing, "audit"), object!([]));
    let mut endpoint = open(
        br#"{"providers":["partial"],"hook_factory":true}"#,
        Some(peer),
    )
    .unwrap();
    assert_eq!(endpoint.call("start", &request()).unwrap_err().code, 2);
    for expected in ["worker.cleanup", "registry.hooks.close"] {
        assert_eq!(
            closed.recv_timeout(Duration::from_secs(2)).unwrap(),
            expected
        );
    }
    assert_eq!(get(&mut *endpoint, "enforcement"), Value::Null);
    assert!(endpoint.call("activate", &[]).is_err());
}
