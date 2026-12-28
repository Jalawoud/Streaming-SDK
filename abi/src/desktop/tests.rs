use super::*;
use serde_json::Value;
fn picture() -> Vec<u8> {
    let mut data=br#"{"Cpu":{"width":128,"height":96,"format":"Rgba8","sequence":7,"timestamp_ns":1000,"planes":[{"offset":0,"stride":512}]}}"#.to_vec();
    data.push(b'\n');
    data.extend((0..128 * 96 * 4).map(|n| n as u8));
    data
}
fn call(handle: &mut dyn Endpoint, method: &str, input: &[u8]) -> Value {
    parse(&handle.call(method, input).unwrap()).unwrap()
}
#[test]
fn timeline_reopens_preserving_cadence_and_ownership() {
    let consumed = Arc::new(AtomicBool::new(false));
    let busy = consumed.clone();
    let mut endpoint = open(
        br#"{"repeat_ns":1}"#,
        Some(Peer::new(move |m, _| {
            assert_eq!(m, "desktop.capture");
            if busy.swap(true, Ordering::Relaxed) {
                Ok(Vec::new())
            } else {
                Ok(picture())
            }
        })),
    )
    .unwrap();
    let d = endpoint.as_mut();
    call(d, "capture.start", b"");
    assert_eq!(call(d, "first", b"")["sequence"], 7);
    assert!(d.call("request", b"").is_err());
    let f = media::decode_frame(&d.call("take", b"").unwrap()).unwrap();
    assert_eq!(f.sequence(), 7);
    std::thread::sleep(Duration::from_millis(1));
    call(d, "request", b"");
    assert_eq!(call(d, "wait", b"")["sequence"], 8);
    call(d, "capture.retire", b"");
    consumed.store(false, Ordering::Relaxed);
    call(d, "capture.start", b"");
    assert_eq!(call(d, "capture", b"")["sequence"], 9);
}
#[test]
fn malformed_peer_disarms_repetition_and_recovery_works() {
    use std::sync::atomic::AtomicUsize;
    let count = AtomicUsize::new(0);
    let mut endpoint = open(
        br#"{"repeat_ns":1}"#,
        Some(Peer::new(move |_, _| {
            Ok(match count.fetch_add(1, Ordering::Relaxed) {
                1 => b"bad".to_vec(),
                2 => Vec::new(),
                _ => picture(),
            })
        })),
    )
    .unwrap();
    let d = endpoint.as_mut();
    call(d, "capture.start", b"");
    call(d, "capture", b"");
    call(d, "discard", b"");
    assert!(d.call("capture", b"").is_err());
    assert!(call(d, "capture", b"").is_null());
    assert_eq!(call(d, "capture", b"")["sequence"], 8);
}
#[test]
fn supervised_layers_do_not_forward_denied_requests() {
    let mut endpoint = open(
        b"{}",
        Some(Peer::new(move |m, b| match m {
            "desktop.service.authorize" => Ok(vec![u8::from(b == b"allowed")]),
            "desktop.service.invoke" if b == b"allowed" => Ok(b.to_vec()),
            "desktop.input.apply" if b == br#"{"Key":{"usage":4,"pressed":true}}"# => Ok(vec![]),
            "desktop.input.feedback" => json(object!([])),
            "desktop.audio.packet" => Ok(vec![1, 0, 0, 0, 0, 0, 0, 0, 0, 255]),
            "desktop.session.prepare" => {
                assert_eq!(service("worker.cancelled", b"")?, b"false");
                json(object!({"rumble_percent":55}))
            }
            _ => Err(Error::unsupported()),
        })),
    )
    .unwrap();
    let d = endpoint.as_mut();
    assert!(d.call("service.reserve", b"denied").is_err());
    for op in ["service.reserve", "service.invoke", "service.ready"] {
        assert_eq!(d.call(op, b"allowed").unwrap(), b"allowed");
    }
    call(d, "input.apply", br#"{"Key":{"usage":4,"pressed":true}}"#);
    assert_eq!(call(d, "input.feedback", b""), object!([]));
    assert_eq!(
        d.call("audio.packet", b"100").unwrap(),
        [1, 0, 0, 0, 0, 0, 0, 0, 0, 255]
    );
    let info=br#"{"session_id":1,"generation":4,"resuming":false,"app_id":3,"width":640,"height":480,"fps":60,"bitrate_bps":1000000,"codec":"H264","bit_depth":"Eight","chroma":"Yuv420","hdr_requested":false,"audio":true,"audio_duration_ms":5,"controller":true,"haptics_pcm":false}"#;
    assert_eq!(call(d, "session.prepare", info)["rumble_percent"], 55);
    call(d, "layers.close", b"");
}
#[cfg(feature = "streaming-host-encode")]
#[test]
#[ignore = "requires FFmpeg with libx264"]
fn qualified_video_round_trip() {
    qualified("qualify", 7);
    qualified("qualify.with", 8);
}
#[cfg(feature = "streaming-host-encode")]
fn qualified(method: &str, expected: u64) {
    use host::encoder::{Codec, FrameKind, FrameRate, PixelFormat};
    let mut d = open(
        br#"{"timeout_ms":3000}"#,
        Some(Peer::new(|op, b| match op {
            "desktop.enqueue" => Ok(vec![u8::from(media::decode_frame(b)?.sequence() > 7)]),
            "desktop.capture" => Ok(picture()),
            _ => Err(Error::unsupported()),
        })),
    )
    .unwrap();
    d.call("capture.start", b"").unwrap();
    d.call("first", b"").unwrap();
    let config = EncoderConfig::new(
        Codec::H264,
        128,
        96,
        FrameRate {
            numerator: 60,
            denominator: 1,
        },
        2_000_000,
        FrameKind::Cpu(PixelFormat::Rgba8),
    );
    let setup = json(object!({"provider":"ffmpeg","config":config,"require":"software"})).unwrap();
    d.call("encoder.start", &setup).unwrap();
    let out = d.call(method, b"").unwrap();
    let size = u32::from_le_bytes(out[..4].try_into().unwrap()) as usize;
    let DrainResult::Output(unit) = media::decode_output(&out[4..4 + size]).unwrap() else {
        panic!("missing qualified frame")
    };
    assert!(unit.keyframe && !unit.bytes.is_empty());
    assert_eq!(unit.sequence, expected);
    d.call("capture", b"").unwrap();
    d.call("submit", b"").unwrap();
    assert!(d.call("drain", b"").is_err());
    d.call("capture.retire", b"").unwrap();
    d.call("drain", b"").unwrap();
}

#[test]
fn first_filter_mapping_and_cancellation_preserve_timeline() {
    use std::sync::atomic::AtomicUsize;
    let count = AtomicUsize::new(0);
    let stop = Arc::new(AtomicBool::new(false));
    let reader = stop.clone();
    let mut handle = open(
        br#"{"watch_stop":true}"#,
        Some(Peer::new(move |op, data| match op {
            "desktop.capture.init" => Ok(vec![]),
            "desktop.cancelled" => Ok(vec![reader.load(Ordering::Acquire) as u8]),
            "desktop.capture" => Ok(picture()),
            "desktop.accept" => Ok(vec![u8::from(count.fetch_add(1, Ordering::Relaxed) > 0)]),
            "desktop.inspect" => json(media::decode_frame(data)?.sequence()),
            _ => Err(Error::unsupported()),
        })),
    )
    .unwrap();
    let d = handle.as_mut();
    assert!(
        d.call(
            "capture.start",
            br#"{"resources":{"missing":"d3d11.texture"}}"#
        )
        .is_err()
    );
    assert!(d.call("capture.start", br#"{"startup_ms":0}"#).is_err());
    call(
        d,
        "capture.start",
        br#"{"init":true,"startup_ms":500,"sequence_offset":10}"#,
    );
    assert_eq!(call(d, "first.accept", b"")["sequence"], 18);
    assert_eq!(call(d, "inspect", b""), 18);
    call(d, "discard", b"");
    stop.store(true, Ordering::Release);
    assert!(d.call("first", b"").is_err());
    stop.store(false, Ordering::Release);
    call(d, "request.wake", b"");
    assert_eq!(call(d, "wait.wake", b"")["sequence"], 19);
    call(d, "capture.retire", b"");
    assert_eq!(call(d, "capture.sample", b"")["sequence"], 20);
    call(d, "discard", b"");
    for (op, wait, seq) in [
        ("stage.try", "wait.blocking", 21),
        ("stage.wake", "wait.wake", 22),
    ] {
        call(d, op, &picture());
        if op == "stage.try" {
            assert!(d.call("wait.wake", b"").is_err());
        }
        assert_eq!(call(d, wait, b"")["sequence"], seq);
        call(d, "discard", b"");
    }
}

#[test]
fn workers_and_diagnostics() {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut handle = open(
        b"{}",
        Some(Peer::new(move |op, data| match op {
            "desktop.video.init" => Ok(vec![]),
            "desktop.video.encode" => json(media::decode_frame(data)?.dimensions()),
            "desktop.service.invoke" => Ok(data.to_vec()),
            "desktop.cleanup.warning" => {
                tx.send(parse::<Warning>(data)?).unwrap();
                Ok(vec![])
            }
            _ => Err(Error::unsupported()),
        })),
    )
    .unwrap();
    let d = handle.as_mut();
    for op in ["video.start", "video.init"] {
        call(d, op, b"");
        assert_eq!(call(d, "video.encode", &picture()), object!([128, 96]));
        call(d, "video.close", b"");
    }
    assert_eq!(d.call("service.slot", b"hello").unwrap(), b"hello");
    call(d, "input.start", b"");
    call(d, "cleanup.warn", br#""Busy provider""#);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(2)).unwrap().reason,
        "Busy provider"
    );
    let mut w = Warning::new("Cleanup notice", "safe", "retiring");
    call(d, "cleanup.enqueue", &json(&w).unwrap());
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), w);
    w.reason.clear();
    assert!(d.call("cleanup.enqueue", &json(&w).unwrap()).is_err());
}

#[test]
fn cancelled_startup_must_finish_before_retry() {
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;
    let attempts = AtomicUsize::new(0);
    let (started, rx) = mpsc::channel();
    let (release, ack) = mpsc::channel();
    let ack = std::sync::Mutex::new(ack);
    let mut handle = open(
        b"{}",
        Some(Peer::new(move |op, _| match op {
            "desktop.audio.init" => {
                if attempts.fetch_add(1, Ordering::Relaxed) == 0 {
                    assert_eq!(service("worker.cancelled", b"")?, b"false");
                    started.send(()).unwrap();
                    ack.lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(2))
                        .unwrap();
                    assert_eq!(service("worker.cancelled", b"")?, b"true");
                }
                Ok(vec![])
            }
            "desktop.audio.packet" => Ok(vec![]),
            _ => Err(Error::unsupported()),
        })),
    )
    .unwrap();
    let d = handle.as_mut();
    call(d, "audio.start", b"");
    rx.recv_timeout(Duration::from_secs(2)).unwrap();
    call(d, "audio.cancel", b"");
    assert_eq!(d.call("audio.start", b"").unwrap_err().code, 4);
    release.send(()).unwrap();
    let wait = |d: &mut dyn Endpoint| {
        let end = Instant::now() + Duration::from_secs(2);
        loop {
            let answer = d.call("audio.ready", b"");
            if !matches!(&answer,Ok(v) if v==b"false") {
                return answer;
            }
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    assert!(wait(d).is_err());
    call(d, "audio.start", b"");
    assert_eq!(wait(d).unwrap(), b"true");
    assert!(d.call("audio.packet", b"1000").unwrap().is_empty());
    call(d, "audio.retire_async", b"");
}

// Sentinel addresses are never dereferenced. This checks table ownership and
// dynamic view scope, independently of GPU driver availability.
const NATIVE:&[u8]=b"{\"Native\":{\"width\":128,\"height\":96,\"sequence\":7,\"timestamp_ns\":125,\"format\":{\"D3d11Texture\":\"Rgba8\"},\"color\":null,\"subresource_index\":0,\"resource\":\"pixel\",\"synchronization\":{\"WindowsFence\":{\"resource\":\"sync\",\"value\":99}}}}\n";

#[test]
fn native_lifetime_tracks_retirement_and_view_scope() {
    let texture = Arc::new(());
    let fence = Arc::new(());
    let texture_addr = NonZeroUsize::new(21).unwrap();
    let fence_addr = NonZeroUsize::new(29).unwrap();
    let mut endpoint = open(
        b"{}",
        Some(Peer::new(move |method, _| match method {
            "desktop.capture" => Ok(NATIVE.to_vec()),
            "desktop.inspect" | "desktop.video.encode" => {
                assert_eq!(view("texture", "d3d11.texture")?, (texture_addr, 0));
                assert_eq!(view("fence", "d3d11.fence")?, (fence_addr, 0));
                assert!(view("texture", "cv.pixel_buffer").is_err());
                Ok(vec![42])
            }
            _ => Err(Error::unsupported()),
        })),
    )
    .unwrap();
    let d = endpoint.as_mut();
    let grant = br#"{"resources":{"pixel":"d3d11.texture","sync":"d3d11.fence"}}"#;
    let pinned = |f: &mut dyn FnMut()| {
        with_test_resource(
            "pixel",
            "d3d11.texture",
            texture_addr,
            0,
            texture.clone(),
            || with_test_resource("sync", "d3d11.fence", fence_addr, 0, fence.clone(), f),
        )
    };
    assert!(d.call("stage", NATIVE).is_err());
    pinned(&mut || {
        call(d, "stage", NATIVE);
    });
    assert_eq!(Arc::strong_count(&texture), 2);
    assert!(d.call("take", b"").is_err());
    assert_eq!(d.call("inspect", b"").unwrap(), [42]);
    assert!(view("texture", "d3d11.texture").is_err());
    call(d, "discard", b"");
    assert_eq!(Arc::strong_count(&texture), 1);
    assert_eq!(Arc::strong_count(&fence), 1);
    pinned(&mut || {
        call(d, "capture.start", grant);
    });
    assert_eq!(call(d, "capture", b"")["dimensions"], object!([128, 96]));
    assert_eq!(d.call("inspect", b"").unwrap(), [42]);
    call(d, "capture.retire", b"");
    assert_eq!(Arc::strong_count(&texture), 1);
    assert_eq!(Arc::strong_count(&fence), 1);
    call(d, "video.start", b"");
    pinned(&mut || {
        assert_eq!(d.call("video.encode", NATIVE).unwrap(), [42]);
    });
    call(d, "video.close", b"");
    assert_eq!(Arc::strong_count(&texture), 1);
    pinned(&mut || {
        call(d, "capture.start", b"{}");
    });
    assert!(d.call("capture", b"").is_err());
}

#[test]
fn async_retirement_pins_resources_while_peer_is_running() {
    use std::sync::mpsc;
    let (start, started) = mpsc::channel();
    let (finish, release) = mpsc::channel();
    let release = std::sync::Mutex::new(release);
    let lease = Arc::new(());
    let mut d = open(
        b"{}",
        Some(Peer::new(move |op, _| {
            assert_eq!(op, "desktop.capture");
            start.send(()).unwrap();
            release
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(3))
                .unwrap();
            Ok(Vec::new())
        })),
    )
    .unwrap();
    with_test_resource(
        "pixel",
        "d3d11.texture",
        NonZeroUsize::new(11).unwrap(),
        0,
        lease.clone(),
        || {
            d.call(
                "capture.start",
                br#"{"resources":{"pixel":"d3d11.texture"}}"#,
            )
            .unwrap();
        },
    );
    d.call("request", b"").unwrap();
    started.recv_timeout(Duration::from_secs(3)).unwrap();
    d.call("capture.retire_async", b"").unwrap();
    drop(d);
    assert_eq!(Arc::strong_count(&lease), 2);
    finish.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while Arc::strong_count(&lease) != 1 {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn capture_reports_are_checked_even_when_diagnostics_are_dropped() {
    use host::outcome::contract::{self, Effect, InvalidEffects, Scenario::*};
    contract::verify_with_invalid_effects(
        InvalidEffects {
            unanswered: Effect::Delivered,
            unexplained_fallback: Effect::Delivered,
            contradictory_disposition: Effect::Delivered,
        },
        |scenario| {
            let observed = Arc::new(AtomicBool::new(false));
            let log = observed.clone();
            let logger = Logger::with_diagnostics(move |event| {
                if let host::logging::Diagnostic::Warning(w) = event {
                    assert_eq!(w.operation, "capture.frame");
                    log.store(true, Ordering::Release)
                }
                Err(std::io::Error::other("missing sink"))
            });
            let reply = Peer::new(move |_, _| {
                let change = |reason: &str, action| {
                    Decision::with_explanation(
                        Warning::new("Capture warning", reason, "Alternate source required")
                            .for_operation("capture.frame", action),
                    )
                };
                let decision = match scenario {
                    Fulfilled | Idle | Recovery => Decision::fulfilled(),
                    Failed | ContradictoryDisposition => {
                        change("Unavailable", FailureAction::FailOperation)
                    }
                    UnexplainedFallback => change("", FailureAction::UseFallback),
                    Unanswered => Decision::default(),
                    ExplainedFallback => change("Using alternate", FailureAction::UseFallback),
                };
                let mut report =
                    json(object!({"decision":decision,"failed":matches!(scenario,Failed)}))?;
                report.push(b'\n');
                if !matches!(scenario, Idle | Failed) {
                    report.extend_from_slice(&picture())
                }
                Ok(report)
            });
            let mut source = super::frames::reported_fixture(reply);
            let result = services::stream_layers::capture_frame(&logger, &mut source);
            let effect = match result {
                Ok(None) => Effect::Idle,
                Err(_) => Effect::Failed,
                Ok(Some(f)) => {
                    assert_eq!(f.sequence(), 7);
                    if matches!(scenario, ExplainedFallback) {
                        Effect::Fallback
                    } else {
                        Effect::Delivered
                    }
                }
            };
            (effect, observed.load(Ordering::Acquire))
        },
    )
}

#[test]
fn initializer_scope_is_live_only_during_the_callback() -> Result<()> {
    use std::sync::mpsc;
    let (send, recv) = mpsc::channel();
    let mut d = open(
        b"{}",
        Some(Peer::new(move |name, _| match name {
            "desktop.input.init"
            | "desktop.service.init"
            | "desktop.session.init"
            | "desktop.audio.init"
            | "desktop.video.init"
            | "desktop.capture.init" => {
                assert_eq!(service("worker.cancelled", b"")?, b"false");
                service("worker.reserve", br#""independent""#)?;
                if name == "desktop.video.init" {
                    service("worker.defer_cleanup", br#""desktop.video.test""#)?;
                }
                send.send(name.to_owned()).unwrap();
                Ok(vec![])
            }
            "worker.cleanup" => {
                assert!(service("worker.cancelled", b"").is_err());
                send.send(name.to_owned()).unwrap();
                json(())
            }
            _ => Err(Error::unsupported()),
        })),
    )?;
    for op in [
        "session.init",
        "audio.init",
        "input.init",
        "service.init",
        "video.init",
        "capture.start",
    ] {
        let input: &[u8] = if op == "capture.start" {
            br#"{"init":true,"startup_ms":500}"#
        } else {
            b""
        };
        d.call(op, input)?;
        assert_eq!(
            recv.recv_timeout(Duration::from_secs(2)).unwrap(),
            format!("desktop.{}", op.replace("start", "init"))
        );
        assert!(service("worker.cancelled", b"").is_err());
        assert!(d.call(op, input).is_err());
    }
    d.call("video.close", b"")?;
    assert_eq!(
        recv.recv_timeout(Duration::from_secs(2)).unwrap(),
        "worker.cleanup"
    );
    Ok(())
}

#[test]
fn conversion_runs_on_capture_thread_and_bad_reply_fails_its_own_receipt() -> Result<()> {
    use std::{sync::Mutex, thread};
    let endpoint = thread::current().id();
    let worker = Mutex::new(None);
    let first = AtomicBool::new(true);
    let mut d = open(
        b"{}",
        Some(Peer::new(move |method, input| match method {
            "desktop.capture" => {
                *worker.lock().unwrap() = Some(thread::current().id());
                Ok(picture())
            }
            "desktop.capture.map" => {
                assert_ne!(thread::current().id(), endpoint);
                assert_eq!(Some(thread::current().id()), *worker.lock().unwrap());
                let EncoderFrame::Cpu(mut frame) = media::decode_frame(input)? else {
                    panic!()
                };
                assert_eq!(frame.sequence, 7);
                if first.swap(false, Ordering::SeqCst) {
                    return Ok(vec![2, 255]);
                }
                frame.bytes[0] = 99;
                frame.sequence = 34;
                let mut mapped = vec![2];
                mapped.extend(media::encode_frame(&EncoderFrame::Cpu(frame))?);
                Ok(mapped)
            }
            _ => Err(Error::unsupported()),
        })),
    )?;
    assert!(d.call("capture.sample", br#"{"map":true}"#).is_err());
    d.call("capture.start", br#"{"map":true,"sequence_offset":3}"#)?;
    assert!(d.call("capture", b"").is_err());
    assert!(d.call("take", b"").is_err());
    assert_eq!(call(d.as_mut(), "capture", b"")["sequence"], 37);
    let EncoderFrame::Cpu(frame) = media::decode_frame(&d.call("take", b"")?)? else {
        panic!()
    };
    assert_eq!(frame.bytes[0], 99);
    Ok(())
}

#[test]
fn shared_slot_and_worker_preserve_identity_and_isolate_late_replies() -> Result<()> {
    use std::{
        sync::{Mutex, mpsc},
        thread,
    };
    let (entered, rx) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let gate = Mutex::new(gate);
    let mut owner = open(
        b"{}",
        Some(Peer::new(move |method, input| match method {
            "desktop.service.init" => Ok(vec![]),
            "desktop.service.authorize" => Ok(vec![u8::from(input == b"allowed")]),
            "desktop.service.invoke" => {
                if input == b"hold" {
                    entered.send(()).unwrap();
                    gate.lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(4))
                        .unwrap();
                }
                Ok(input.to_vec())
            }
            _ => Err(Error::unsupported()),
        })),
    )?;
    assert!(owner.share("desktop.service").is_err());
    owner.call("service.init", b"")?;
    let owners = [
        owner.share("desktop.slot")?,
        owner.share("desktop.service")?,
    ];
    let mut client = with_shared(&owners, || {
        open(
            br#"{"timeout_ms":30}"#,
            Some(Peer::new(|_, _| panic!("substituted peer"))),
        )
    })?;
    drop(owner);
    assert!(client.call("service.init", b"").is_err());
    for op in ["service.slot", "service.invoke"] {
        let grants = owners.clone();
        let first = thread::spawn(move || {
            let mut worker = with_shared(&grants, || open(br#"{"timeout_ms":200}"#, None)).unwrap();
            worker.call(op, b"hold")
        });
        rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(client.call(op, b"busy").unwrap_err().code, 4);
        if op == "service.slot" {
            release.send(()).unwrap();
            assert_eq!(first.join().unwrap()?, b"hold");
            assert_eq!(client.call(op, b"next")?, b"next");
        } else {
            assert_eq!(first.join().unwrap().unwrap_err().code, 2);
            assert_eq!(
                client
                    .call("service.ready", b"still busy")
                    .unwrap_err()
                    .code,
                4
            );
            release.send(()).unwrap();
            let mut next = with_shared(&owners, || open(b"{}", None))?;
            assert_eq!(next.call("service.ready", b"fresh")?, b"fresh");
            assert!(client.call("service.reserve", b"denied").is_err());
            assert_eq!(client.call("service.reserve", b"allowed")?, b"allowed");
        }
    }
    Ok(())
}

#[test]
fn peer_cadence_releases_a_separate_native_grant_after_the_last_repeat() -> Result<()> {
    use std::sync::atomic::AtomicUsize;

    let live = Arc::new(());
    let saved = Arc::new(());
    let live_address = NonZeroUsize::new(17).unwrap();
    let saved_address = NonZeroUsize::new(23).unwrap();
    let samples = AtomicUsize::new(0);
    let retains = AtomicUsize::new(0);
    let mut desktop = open(
        br#"{"repeat_ns":20}"#,
        Some(Peer::new(move |method, _| match method {
            "desktop.capture" => Ok(if samples.fetch_add(1, Ordering::Relaxed) == 0 {
                NATIVE.to_vec()
            } else {
                Vec::new()
            }),
            "desktop.capture.clock" => {
                let now = samples.load(Ordering::Relaxed) as u64 * 20 + 100;
                Ok(now.to_le_bytes().to_vec())
            }
            "desktop.capture.retain" => {
                let texture = view("texture", "d3d11.texture")?.0;
                if retains.fetch_add(1, Ordering::Relaxed) == 0 {
                    assert_eq!(texture, live_address);
                    let mut copy = vec![2];
                    copy.extend(
                        std::str::from_utf8(NATIVE)
                            .unwrap()
                            .replace("pixel", "saved")
                            .as_bytes(),
                    );
                    Ok(copy)
                } else {
                    assert_eq!(texture, saved_address);
                    Ok(Vec::new())
                }
            }
            "desktop.inspect" => json(view("texture", "d3d11.texture")?.0.get()),
            _ => Err(Error::unsupported()),
        })),
    )?;
    let d = desktop.as_mut();
    let grant = br#"{"peer_clock":true,"peer_retain":true,"resources":{"pixel":"d3d11.texture","saved":"d3d11.texture","sync":"d3d11.fence"}}"#;
    with_test_resource(
        "pixel",
        "d3d11.texture",
        live_address,
        0,
        live.clone(),
        || {
            with_test_resource(
                "saved",
                "d3d11.texture",
                saved_address,
                0,
                saved.clone(),
                || {
                    with_test_resource(
                        "sync",
                        "d3d11.fence",
                        NonZeroUsize::new(29).unwrap(),
                        0,
                        (),
                        || {
                            call(d, "capture.start", grant);
                        },
                    )
                },
            )
        },
    );
    assert_eq!(call(d, "capture", b"")["timestamp_ns"], 125);
    assert_eq!(call(d, "inspect", b""), 17);
    call(d, "discard", b"");
    let second = call(d, "capture", b"");
    assert_eq!(second["sequence"], 8);
    assert_eq!(second["timestamp_ns"], 140);
    assert_eq!(call(d, "inspect", b""), 23);
    assert!(view("texture", "d3d11.texture").is_err());
    call(d, "discard", b"");
    assert!(call(d, "capture", b"").is_null());
    call(d, "capture.retire", b"");
    assert_eq!(Arc::strong_count(&live), 1);
    assert_eq!(Arc::strong_count(&saved), 1);
    Ok(())
}
