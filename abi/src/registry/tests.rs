use super::*;
use host::encoder::{Codec, EncoderCandidate, EncoderResult, FrameKind, FrameRate, PixelFormat};
use host::outcome::Decision as Outcome;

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

#[cfg(feature = "vibeshine-encode")]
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
