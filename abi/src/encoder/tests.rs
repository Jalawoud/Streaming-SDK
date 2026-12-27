use super::*;
use host::logging::Warning;
use host::outcome::contract::{self, Effect, Scenario};
use std::sync::{Arc, Mutex};

fn route() -> Vec<u8> {
    json(Route {
        candidate: "software".into(),
        config: EncoderConfig::new(
            Codec::H264,
            128,
            96,
            FrameRate {
                numerator: 60000,
                denominator: 1001,
            },
            2_000_000,
            FrameKind::Cpu(PixelFormat::Rgba8),
        ),
    })
    .unwrap()
}

fn picture() -> Vec<u8> {
    let mut packet=br#"{"Cpu":{"width":128,"height":96,"format":"Rgba8","sequence":71,"timestamp_ns":1000,"planes":[{"offset":0,"stride":512}]}}"#.to_vec();
    packet.push(b'\n');
    packet.extend((0..128 * 96 * 4).map(|n| n as u8));
    packet
}

fn start(endpoint: &mut dyn Endpoint, method: &str) {
    let reply = endpoint.call(method, &route()).unwrap();
    parse::<EncoderResult<()>>(&reply).unwrap().unwrap();
}

#[test]
fn callback_lifecycle_backpressure_and_binary_round_trip() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let saved = calls.clone();
    let peer = Peer::new(move |method, input| {
        let mut log = saved.lock().unwrap();
        log.push(method.to_owned());
        match method {
            "encoder.probe" | "encoder.open" | "encoder.cleanup" => json(EncoderResult::Ok(())),
            "encoder.submit" => {
                let frame = media::decode_frame(input)?;
                assert_eq!(frame.sequence(), 71);
                let EncoderFrame::Cpu(frame) = frame else {
                    panic!()
                };
                assert_eq!(frame.bytes.len(), 128 * 96 * 4);
                assert_eq!(frame.bytes[255], 255);
                json(Completion {
                    result: EncoderResult::Ok(log.iter().filter(|m| *m == method).count() > 1),
                    decision: Decision::fulfilled(),
                })
            }
            "encoder.poll" => media::encode_output(Ok(DrainResult::Pending)),
            "encoder.output_due" => json(EncoderResult::Ok(true)),
            "encoder.drain" if log.iter().filter(|m| *m == method).count() == 1 => {
                media::encode_output(Ok(DrainResult::Output(AccessUnit {
                    sequence: 71,
                    timestamp_ns: 1000,
                    keyframe: true,
                    after_reference_invalidation: false,
                    pyrowave: None,
                    bytes: vec![0, 1, 255, 10],
                })))
            }
            "encoder.drain" => media::encode_output(Ok(DrainResult::Complete)),
            _ => panic!("{method}"),
        }
    });
    let mut endpoint = open(
        br#"{"reuse":{"AfterRelease":"encoder-test-claim"}}"#,
        Some(peer),
    )
    .unwrap();
    assert!(endpoint.call("submit", &picture()).is_err());
    start(&mut *endpoint, "probe");
    start(&mut *endpoint, "open");
    assert!(endpoint.call("open", &route()).is_err());
    let mut short = picture();
    short.pop();
    assert!(endpoint.call("submit", &short).is_err());
    for accepted in [false, true] {
        let reply = endpoint.call("submit", &picture()).unwrap();
        let completion: Completion<EncoderResult<bool>> = parse(&reply).unwrap();
        assert_eq!(completion.result, Ok(accepted));
        assert_eq!(completion.decision, Decision::fulfilled());
    }
    assert!(endpoint.call("submit", &picture()).is_err());
    assert_eq!(endpoint.call("poll", &[]).unwrap(), b"\"Pending\"\n");
    assert_eq!(endpoint.call("output_due", &[]).unwrap(), br#"{"Ok":true}"#);
    let DrainResult::Output(output) =
        media::decode_output(&endpoint.call("drain", &[]).unwrap()).unwrap()
    else {
        panic!()
    };
    assert_eq!(output.bytes, [0, 1, 255, 10]);
    assert!(endpoint.call("submit", &picture()).is_err());
    assert_eq!(endpoint.call("drain", &[]).unwrap(), b"\"Complete\"\n");
    endpoint.call("cleanup", &[]).unwrap();
    drop(endpoint);
    assert_eq!(
        calls
            .lock()
            .unwrap()
            .iter()
            .filter(|s| *s == "encoder.cleanup")
            .count(),
        2
    );
}

#[test]
fn control_contract_preserves_audit_when_diagnostic_sink_fails() {
    let current = Arc::new(Mutex::new(Scenario::Fulfilled));
    let next = current.clone();
    let peer = Peer::new(move |method, _| {
        if method != "encoder.control" {
            return json(EncoderResult::Ok(()));
        }
        use Scenario::*;
        let fallback = Decision::with_explanation(
            Warning::new(
                "Control changed",
                "Reopening required",
                "The current session cannot apply this setting.",
            )
            .for_operation("encoder.control", FailureAction::Degrade)
            .with_audit_id(74),
        );
        let error = EncoderError::new(EncoderErrorKind::Failed, "The requested control failed")
            .with_audit_id(75);
        let (result, decision) = match *next.lock().unwrap() {
            Fulfilled | Recovery => (Ok(ControlResult::Applied), Decision::fulfilled()),
            Idle => (Ok(ControlResult::Unsupported), fallback),
            ExplainedFallback => (Ok(ControlResult::Reopen), fallback),
            Failed => (
                Err(error.clone()),
                Decision::with_explanation(error.warning(
                    "encoder.control",
                    FailureAction::FailOperation,
                    "Control failed",
                    "Current settings remain active.",
                )),
            ),
            Unanswered => (Ok(ControlResult::Applied), Decision::default()),
            UnexplainedFallback => (Ok(ControlResult::Reopen), Decision::fulfilled()),
            ContradictoryDisposition => (Err(error), Decision::fulfilled()),
        };
        json(Completion { result, decision })
    });
    let violation = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reported = violation.clone();
    use std::sync::atomic::Ordering;
    let mut endpoint = Encoder {
        provider: Some(Box::new(foreign::Provider {
            peer,
            reuse: ResourceReuse::Independent,
        })),
        active: None,
        logger: Logger::with_diagnostics(move |record| {
            if let host::logging::Diagnostic::Warning(w) = record
                && w.warning == "Plugin operation outcome violated its contract"
            {
                reported.store(true, Ordering::SeqCst);
            }
            Err(std::io::ErrorKind::BrokenPipe.into())
        }),
    };
    start(&mut endpoint, "open");
    contract::verify(|scenario| {
        *current.lock().unwrap() = scenario;
        let reply = endpoint.call("control", br#""RequestKeyframe""#).unwrap();
        let completion: Completion<EncoderResult<ControlResult>> = parse(&reply).unwrap();
        completion
            .decision
            .check_result(completion.result.is_ok())
            .unwrap();
        let effect = match completion.result {
            Ok(ControlResult::Applied) => Effect::Delivered,
            Ok(ControlResult::Unsupported) => Effect::Idle,
            Ok(ControlResult::Reopen) => {
                assert_eq!(
                    completion.decision.explanation().unwrap().audit_id,
                    Some(74)
                );
                Effect::Fallback
            }
            Err(e) => {
                if matches!(
                    scenario,
                    Scenario::Failed | Scenario::ContradictoryDisposition
                ) {
                    assert_eq!(e.audit_id(), Some(75));
                    assert_eq!(
                        completion.decision.explanation().unwrap().audit_id,
                        Some(75)
                    )
                }
                Effect::Failed
            }
        };
        (effect, violation.swap(false, Ordering::SeqCst))
    });
}

#[test]
fn unconfirmed_release_fences_a_conflicting_provider() {
    let peer = Peer::new(|method, _| {
        if method == "encoder.cleanup" {
            return json(EncoderResult::<()>::Err(
                EncoderError::new(EncoderErrorKind::Failed, "Resource still busy")
                    .with_audit_id(92),
            ));
        }
        json(EncoderResult::Ok(()))
    });
    let options = br#"{"reuse":{"AfterRelease":"abi-encoder-failed-release"}}"#;
    let mut first = open(options, Some(peer.clone())).unwrap();
    start(&mut *first, "open");
    let mut next = open(options, Some(peer)).unwrap();
    let mut blocked = || {
        let reply = next.call("open", &route()).unwrap();
        parse::<EncoderResult<()>>(&reply)
            .unwrap()
            .unwrap_err()
            .kind()
    };
    assert_eq!(blocked(), EncoderErrorKind::Interrupted);
    drop(first);
    assert_eq!(blocked(), EncoderErrorKind::Interrupted);
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[test]
fn descriptors_are_duplicated_and_malformed_planes_rejected() {
    use std::os::fd::AsRawFd;
    let source = std::fs::File::open("/dev/null").unwrap();
    let packet = |fd| {
        format!(
            "{{\"DmaBuf\":{{\"width\":1,\"height\":1,\"fourcc\":0,\"modifier\":0,\"sequence\":1,\"timestamp_ns\":2,\"color\":\"Unknown\",\"planes\":[{{\"fd\":{fd},\"offset\":0,\"pitch\":4}}]}}}}\n"
        )
    };
    assert!(media::decode_frame(packet(-1).as_bytes()).is_err());
    let frame = media::decode_frame(packet(source.as_raw_fd()).as_bytes()).unwrap();
    let EncoderFrame::DmaBuf(ref dma) = frame else {
        panic!()
    };
    assert_ne!(dma.planes[0].dma_buf.as_raw_fd(), source.as_raw_fd());
    assert!(media::decode_frame(&media::encode_frame(&frame).unwrap()).is_ok());
    drop(frame);
    source.metadata().unwrap();
}

#[cfg(feature = "vibeshine-encode")]
#[test]
#[ignore = "requires FFmpeg built with libx264"]
fn ffmpeg_encodes_a_real_h264_access_unit() {
    let mut endpoint = open(br#"{"provider":"ffmpeg"}"#, None).unwrap();
    let candidates = endpoint.call("enumerate", &[]).unwrap();
    let list = parse::<EncoderResult<Vec<EncoderCandidate>>>(&candidates)
        .unwrap()
        .unwrap();
    assert!(
        list.iter()
            .any(|c| c.id == "software" && c.codecs.contains(&Codec::H264))
    );
    start(&mut *endpoint, "probe");
    start(&mut *endpoint, "open");
    let reply = endpoint.call("submit", &picture()).unwrap();
    let completion: Completion<EncoderResult<bool>> = parse(&reply).unwrap();
    assert_eq!(completion.result, Ok(true));
    let packet = endpoint.call("poll", &[]).unwrap();
    let DrainResult::Output(unit) = media::decode_output(&packet).unwrap() else {
        panic!()
    };
    assert_eq!((unit.sequence, unit.timestamp_ns), (71, 1000));
    assert!(unit.keyframe);
    assert!(unit.bytes.windows(4).any(|n| n == [0, 0, 1, 0x67]));
    endpoint.call("cleanup", &[]).unwrap();
}

#[test]
fn helpers_preserve_tuning_and_copy_only_the_requested_plane() {
    let mut endpoint = open(b"{}", None).unwrap();
    let defaults = RtxHdrSettings::default();
    let params = json((defaults, serde_json::json!({"custom":{"Integer":42}}))).unwrap();
    let tuned = endpoint.call("write_tuning", &params).unwrap();
    let tuning: BTreeMap<String, TuningValue> = parse(&tuned).unwrap();
    assert_eq!(tuning["custom"], TuningValue::Integer(42));
    let parsed = endpoint.call("rtx_hdr", &tuned).unwrap();
    assert_eq!(
        parse::<EncoderResult<RtxHdrSettings>>(&parsed).unwrap(),
        Ok(defaults)
    );
    let mut frame = vec![0];
    frame.extend(picture());
    let bytes = endpoint.call("plane_bytes", &frame).unwrap();
    assert_eq!(bytes.len(), 128 * 96 * 4);
    frame[0] = 1;
    assert!(endpoint.call("plane_bytes", &frame).is_err());
    let result = endpoint
        .call(
            "validated_error",
            br#"{"kind":"Failed","reason":"bad\nreason","audit_id":4}"#,
        )
        .unwrap();
    let error: EncoderError = parse(&result).unwrap();
    assert!(!error.reason().contains('\n'));
    assert_eq!(error.audit_id(), Some(4));
}

#[cfg(target_os = "linux")]
#[test]
fn worker_contract_is_checked_before_using_handoff() {
    let mut endpoint = open(b"{}", None).unwrap();
    let mut descriptor = host::interfaces::Descriptor {
        id: worker::INTERFACE.into(),
        major: worker::MAJOR,
        minor: worker::STARTUP_HANDOFF_MINOR,
        client_crate: None,
        operations: [
            "enumerate",
            "probe",
            "open",
            "submit",
            "poll",
            "control",
            "drain",
            "handoff",
        ]
        .map(String::from)
        .to_vec(),
    };
    assert_eq!(
        endpoint
            .call("worker_descriptor", &json(&descriptor).unwrap())
            .unwrap(),
        b"true"
    );
    descriptor.operations.pop();
    assert_eq!(
        endpoint
            .call("worker_descriptor", &json(&descriptor).unwrap())
            .unwrap(),
        b"false"
    );
    descriptor.operations.pop();
    assert!(
        endpoint
            .call("worker_descriptor", &json(&descriptor).unwrap())
            .is_err()
    );
    assert_eq!(
        endpoint.call("worker_validate_frame", &picture()).unwrap(),
        br#"{"Ok":null}"#
    );
}
