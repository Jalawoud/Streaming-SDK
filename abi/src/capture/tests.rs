use super::*;
use host::stream::GamepadEffect;
use std::sync::{Arc, Mutex};
#[test]
fn raw_pipeline_idle_error_recovery_and_cleanup() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let log = calls.clone();
    let peer = Peer::new(move |m, input| {
        let mut calls = log.lock().unwrap();
        calls.push(m.to_owned());
        match m {
            "capture.frame" => match calls.len() {
                1 => Ok(vec![]),
                2 => Err(Error::failed("capture failed")),
                _ => Ok(vec![0, 255]),
            },
            "video.encode" => {
                assert_eq!(input, [0, 255]);
                Ok(vec![3])
            }
            "video.cleanup" | "capture.cleanup" => Ok(vec![]),
            _ => panic!("invalid call"),
        }
    });
    let mut s = open(b"{}", Some(peer)).unwrap();
    assert!(s.call("capture.encode", &[]).unwrap().is_empty());
    assert!(s.call("capture.encode", &[]).is_err());
    assert_eq!(s.call("capture.encode", &[]).unwrap(), vec![3]);
    s.call("cleanup", &[]).unwrap();
    drop(s);
    assert_eq!(
        *calls.lock().unwrap(),
        [
            "capture.frame",
            "capture.frame",
            "capture.frame",
            "video.encode",
            "video.cleanup",
            "capture.cleanup"
        ]
    );
}
#[test]
fn controller_and_keyboard() {
    let peer = Peer::new(|m, input| match m {
        "input.apply" => {
            assert_eq!(input, br#"{"Text":"hi"}"#);
            Ok(vec![])
        }
        "input.feedback" => {
            Ok(br#"[{"pad":1,"effect":{"Rumble":{"low":300,"high":50}}}]"#.to_vec())
        }
        "input.cleanup" => Ok(vec![]),
        _ => panic!(),
    });
    let mut s = open(br#"{"deadzone":100,"invert_left_y":true}"#, Some(peer)).unwrap();
    s.call("input.apply", br#"{"Text":"hi"}"#).unwrap();
    assert!(s.call("input.apply", br#"{"Text":""}"#).is_err());
    assert!(
        s.call("input.apply", br#"{"GamepadArrival":{"pad":16}}"#)
            .is_err()
    );
    let raw=br#"{"GamepadState":{"pad":0,"active_mask":1,"buttons":0,"left_trigger":0,"right_trigger":0,"left_x":100,"left_y":-32768,"right_x":120,"right_y":0}}"#;
    assert!(matches!(
        parse::<InputEvent>(&s.call("input.adjust", raw).unwrap()).unwrap(),
        InputEvent::GamepadState {
            left_x: 0,
            left_y: 32767,
            right_x: 120,
            ..
        }
    ));
    let events: Vec<GamepadFeedback> = parse(&s.call("input.feedback", &[]).unwrap()).unwrap();
    let data = json(serde_json::json!({"events":events,"rumble_percent":50,"haptics_percent":100}))
        .unwrap();
    let out: Vec<GamepadFeedback> = parse(&s.call("input.attenuate", &data).unwrap()).unwrap();
    assert_eq!(out[0].effect, GamepadEffect::Rumble { low: 150, high: 25 });
    let pcm = GamepadEffect::HapticsPcm(Box::new([30; 960]));
    assert_eq!(parse::<GamepadEffect>(&json(&pcm).unwrap()).unwrap(), pcm);
    assert!(parse::<GamepadEffect>(br#"{"HapticsPcm":[1]}"#).is_err());
}
#[test]
fn black_pixels_and_limiter() {
    let peer = Peer::new(|m, p| {
        assert_eq!(m, "limiter.prepare");
        assert_eq!(p, b"59940");
        Ok(br#"{"DXVK_FRAME_RATE":"60","MANGOHUD":null}"#.to_vec())
    });
    let mut s = open(b"{}", Some(peer)).unwrap();
    assert!(s.call("black.open", b"[0,1]").is_err());
    s.call("black.open", b"[2,1]").unwrap();
    assert_eq!(
        s.call("black.frame", &[]).unwrap(),
        [0, 0, 0, 255, 0, 0, 0, 255]
    );
    assert!(s.call("limiter.resolve", br#"{"stream_rate":0}"#).is_err());
    let reply=s.call("limiter.resolve",br#"{"virtual_display_active":true,"auto_virtual_frame_generation":true,"client_display_rate":59940,"stream_rate":60000}"#).unwrap();
    assert_eq!(
        parse::<serde_json::Value>(&reply).unwrap(),
        serde_json::json!({"requested":true,"rate":59940})
    );
    assert_eq!(
        s.call("limiter.prepare", b"59940").unwrap(),
        br#"{"DXVK_FRAME_RATE":"60","MANGOHUD":null}"#
    );
}
#[test]
fn observed_outcomes_survive_lost_diagnostics() {
    use host::logging::Logger;
    use host::outcome::contract::{self, Effect, Scenario::*};
    let logger = Logger::new(|_| Err(std::io::Error::other("dropped warning")));
    contract::verify(|scenario| {
        let output = checked("capture.frame", |d| match scenario {
            Fulfilled | Recovery => d.fulfill(Ok(Some(1))),
            Idle => d.fulfill(Ok(None)),
            Failed => {
                failure("capture.frame", d);
                Err("capture failed".into())
            }
            ExplainedFallback => {
                *d = Decision::explained(
                    &logger,
                    Warning::new(
                        "Capture fallback",
                        "Primary source failed",
                        "The fallback source supplied the frame",
                    )
                    .for_operation("capture.frame", FailureAction::UseFallback),
                );
                Ok(Some(2))
            }
            Unanswered => Ok(Some(1)),
            UnexplainedFallback => Ok(Some(2)),
            ContradictoryDisposition => {
                failure("capture.frame", d);
                Ok(Some(1))
            }
        });
        match output {
            Ok(Some(1)) => (Effect::Delivered, false),
            Ok(Some(_)) => (Effect::Fallback, false),
            Ok(None) => (Effect::Idle, false),
            Err(e) => (
                Effect::Failed,
                e.message.starts_with("capture.frame: unconfirmed outcome"),
            ),
        }
    })
}

#[test]
fn cleanup_attempts_all_providers_once() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let log = calls.clone();
    let peer = Peer::new(move |m, _| {
        log.lock().unwrap().push(m.to_owned());
        match m {
            "input.feedback" => Ok(b"[]".to_vec()),
            "capture.frame" => Ok(vec![1]),
            "video.encode" | "input.cleanup" | "capture.cleanup" => Ok(Vec::new()),
            "video.cleanup" => Err(Error::failed("device lost")),
            _ => panic!(),
        }
    });
    let mut endpoint = open(b"{}", Some(peer)).unwrap();
    endpoint.call("input.feedback", &[]).unwrap();
    assert!(endpoint.call("capture.encode", &[]).unwrap().is_empty());
    assert!(endpoint.call("cleanup", &[]).is_err());
    endpoint.call("cleanup", &[]).unwrap();
    drop(endpoint);
    assert_eq!(
        *calls.lock().unwrap(),
        [
            "input.feedback",
            "capture.frame",
            "video.encode",
            "video.cleanup",
            "capture.cleanup",
            "input.cleanup"
        ]
    );
}

#[test]
fn layered_callbacks_unwind_in_reverse_and_transform_bytes() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let log = calls.clone();
    let peer = Peer::new(move |m, payload| {
        log.lock().unwrap().push(m.to_owned());
        match m {
            "hook.capture.outer.before" | "hook.capture.inner.before" => Ok(vec![]),
            "capture.frame" => Ok(vec![10]),
            "hook.capture.inner.after" => {
                assert_eq!(payload, [10]);
                Ok(vec![2, 11])
            }
            "hook.capture.outer.after" => {
                assert_eq!(payload, [11]);
                Ok(vec![2, 12])
            }
            "hook.video.filter.before" => {
                assert_eq!(payload, [12]);
                Ok(vec![1, 13])
            }
            "video.encode" => {
                assert_eq!(payload, [13]);
                Ok(vec![14])
            }
            "hook.video.filter.after" => {
                assert_eq!(payload, [14]);
                Ok(vec![2, 15])
            }
            "video.cleanup" | "capture.cleanup" => Ok(vec![]),
            _ => panic!("unexpected {m}"),
        }
    });
    let mut endpoint = open(
        br#"{"hooks":{"capture":["outer","inner"],"video":["filter"]}}"#,
        Some(peer),
    )
    .unwrap();
    assert_eq!(endpoint.call("capture.encode", &[]).unwrap(), [15]);
    assert_eq!(
        *calls.lock().unwrap(),
        [
            "hook.capture.outer.before",
            "hook.capture.inner.before",
            "capture.frame",
            "hook.capture.inner.after",
            "hook.capture.outer.after",
            "hook.video.filter.before",
            "video.encode",
            "hook.video.filter.after"
        ]
    );
}
#[test]
fn hook_revocation_and_input_validation() {
    let peer = Peer::new(|m, payload| match m {
        "hook.input.withdrawn.active" => Ok(b"false".to_vec()),
        "hook.input.edit.active" | "hook.feedback.edit.active" => Ok(b"true".to_vec()),
        "hook.input.edit.before" => {
            if payload == br#"{"GamepadArrival":{"pad":1}}"# {
                Ok(b"\x01{\"GamepadArrival\":{\"pad\":16}}".to_vec())
            } else {
                Ok(b"\x01{\"GamepadArrival\":{\"pad\":3}}".to_vec())
            }
        }
        "input.apply" => {
            assert_eq!(payload, br#"{"GamepadArrival":{"pad":3}}"#);
            Ok(vec![])
        }
        "hook.input.edit.after" | "input.cleanup" => Ok(vec![]),
        "hook.feedback.edit.before" => Ok(b"\x02[]".to_vec()),
        _ => panic!("unexpected {m}"),
    });
    let mut endpoint = open(
        br#"{"hooks":{"guarded":true,"input":["withdrawn","edit"],"feedback":["edit"]}}"#,
        Some(peer),
    )
    .unwrap();
    assert!(
        endpoint
            .call("input.apply", br#"{"GamepadArrival":{"pad":1}}"#)
            .is_err()
    );
    endpoint
        .call("input.apply", br#"{"GamepadArrival":{"pad":2}}"#)
        .unwrap();
    assert_eq!(endpoint.call("input.feedback", &[]).unwrap(), b"[]");
}
#[test]
fn hook_revocation_prevents_return_leak() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let active = AtomicBool::new(true);
    let peer = Peer::new(move |m, _| match m {
        "hook.capture.filter.active" => json(active.load(Ordering::Relaxed)),
        "hook.capture.filter.before" | "capture.cleanup" => Ok(vec![]),
        "capture.frame" => {
            active.store(false, Ordering::Relaxed);
            Ok(vec![2, 4])
        }
        _ => panic!("unauthorized {m}"),
    });
    let mut endpoint = open(
        br#"{"hooks":{"guarded":true,"capture":["filter"]}}"#,
        Some(peer),
    )
    .unwrap();
    assert_eq!(endpoint.call("capture.frame", &[]).unwrap(), [2, 4]);
}
#[test]
fn hooks_reject_unconfirmed_idle_changes_and_invalid_names() {
    let peer = Peer::new(|m, _| match m {
        "hook.capture.filter.before" | "capture.frame" | "capture.cleanup" => Ok(vec![]),
        "hook.capture.filter.after" => Ok(vec![2, 1]),
        _ => panic!("unexpected {m}"),
    });
    assert!(open(br#"{"hooks":{"capture":["a","a"]}}"#, Some(peer.clone())).is_err());
    assert!(open(br#"{"hooks":{"capture":["a.b"]}}"#, Some(peer.clone())).is_err());
    let mut endpoint = open(br#"{"hooks":{"capture":["filter"]}}"#, Some(peer)).unwrap();
    assert!(
        endpoint
            .call("capture.frame", &[])
            .unwrap_err()
            .message
            .contains("unconfirmed outcome")
    );
}

#[test]
fn black_packet_preserves_color_and_sequence_with_host_timestamp() {
    use host::encoder::{ColorInfo, ColorRange, ColorSpace, PixelFormat};
    let mut s = open(b"{}", None).unwrap();
    assert!(s.call("black.packet", b"0").is_err());
    s.call("black.open", b"[2,1]").unwrap();
    let raw = s.call("black.frame", &[]).unwrap();
    assert!(s.call("black.packet", b"-1").is_err());
    let packet = s.call("black.packet", b"18446744073709551615").unwrap();
    let EncoderFrame::Cpu(frame) = crate::encoder::media::decode_frame(&packet).unwrap() else {
        panic!("expected CPU frame")
    };
    assert_eq!(
        (
            frame.width,
            frame.height,
            frame.sequence,
            frame.timestamp_ns
        ),
        (2, 1, 2, u64::MAX)
    );
    assert_eq!(frame.bytes, raw);
    assert_eq!(frame.format, PixelFormat::Rgba8);
    assert_eq!(
        frame.color,
        Some(ColorInfo {
            space: ColorSpace::Srgb,
            range: ColorRange::Full,
            hdr: None
        })
    );
}
