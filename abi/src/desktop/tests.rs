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
            "desktop.session.prepare" => json(object!({"rumble_percent":55})),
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
#[cfg(feature = "vibeshine-encode")]
#[test]
#[ignore = "requires FFmpeg with libx264"]
fn qualified_video_round_trip() {
    use host::encoder::{Codec, FrameKind, FrameRate, PixelFormat};
    let mut d = open(
        br#"{"timeout_ms":3000}"#,
        Some(Peer::new(|_, _| Ok(picture()))),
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
    let out = d.call("qualify", b"").unwrap();
    let size = u32::from_le_bytes(out[..4].try_into().unwrap()) as usize;
    let DrainResult::Output(unit) = media::decode_output(&out[4..4 + size]).unwrap() else {
        panic!("missing qualified frame")
    };
    assert!(unit.keyframe && !unit.bytes.is_empty());
    assert_eq!(unit.sequence, 7);
    d.call("capture", b"").unwrap();
    d.call("submit", b"").unwrap();
    assert!(d.call("drain", b"").is_err());
    d.call("capture.retire", b"").unwrap();
    d.call("drain", b"").unwrap();
}
