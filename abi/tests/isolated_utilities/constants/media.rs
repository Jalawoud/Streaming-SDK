//! Value and validation helpers only, without a live encoder or device.
use super::{Value, json};
use streaming_host_sdk::{
    encoder::{
        Codec, ColorInfo, ControlResult, CpuFrame, CpuPlane, EncoderConfig, EncoderError,
        EncoderErrorKind, EncoderFrame, FrameKind, FrameRate, PixelFormat, RtxHdrSettings,
        check_control_reply, valid_backend_id, valid_preference,
        worker::{Client, supports_startup_handoff, validate_descriptor},
    },
    interfaces::Descriptor,
    logging::{FailureAction, Logger},
    outcome::Decision,
};

fn descriptor() {
    let mut spec = Descriptor {
        id: "streaming.encoder".into(),
        major: 1,
        minor: 4,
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
    validate_descriptor(&spec).unwrap();
    assert!(!supports_startup_handoff(&spec));
    spec.minor = 5;
    assert!(supports_startup_handoff(&spec));
    spec.operations.pop();
    assert!(!supports_startup_handoff(&spec));
    spec.operations.pop();
    assert!(validate_descriptor(&spec).is_err());
}

fn frame() -> Value {
    let mut sample = CpuFrame {
        width: 2,
        height: 2,
        format: PixelFormat::Bgra8,
        color: Some(ColorInfo::default()),
        sequence: 73,
        timestamp_ns: 551,
        bytes: (0..21).collect(),
        planes: vec![CpuPlane {
            offset: 1,
            stride: 12,
        }],
    };
    sample.validate().unwrap();
    assert_eq!(
        sample.plane_bytes(0).unwrap(),
        &(1..21).collect::<Vec<u8>>()
    );
    assert!(sample.plane_bytes(1).is_none());
    sample.bytes.pop();
    assert!(sample.validate().is_err());
    sample.bytes.push(20);
    let current = EncoderFrame::Cpu(sample);
    current.validate().unwrap();
    Client::validate_frame(&current).unwrap();
    assert_eq!(current.kind(), FrameKind::Cpu(PixelFormat::Bgra8));
    assert_eq!(current.color(), Some(ColorInfo::default()));
    json!([
        current.dimensions(),
        current.sequence(),
        current.timestamp_ns()
    ])
}

#[cfg(target_os = "linux")]
fn hdr() {
    use streaming_host_sdk::encoder::HdrMetadata;
    let mut raw = [0u8; 32];
    assert!(HdrMetadata::from_drm_pq(&raw).is_none());
    raw[4] = 2;
    raw[22..24].copy_from_slice(&750u16.to_ne_bytes());
    raw[26..28].copy_from_slice(&725u16.to_ne_bytes());
    let info = HdrMetadata::from_drm_pq(&raw).unwrap();
    assert_eq!(info.max_mastering_luminance, 7_500_000);
    assert_eq!(info.max_content_light_level, 725);
}

pub(super) fn sample() -> Value {
    descriptor();
    #[cfg(target_os = "linux")]
    hdr();
    assert!(valid_backend_id("example.cpu") && !valid_backend_id("bad/name"));
    assert!(valid_preference("example.cpu/test") && !valid_preference("a/b/c"));
    let mut config = EncoderConfig::new(
        Codec::H264,
        640,
        480,
        FrameRate {
            numerator: 60,
            denominator: 1,
        },
        4_000_000,
        FrameKind::Cpu(PixelFormat::Bgra8),
    );
    config.validate().unwrap();
    let tuned = RtxHdrSettings::from_tuning(&config.tuning).unwrap();
    tuned.validate().unwrap();
    let metadata = tuned.mastering_metadata();
    config.width = 0;
    assert!(config.validate().is_err());
    let error = EncoderError::new(EncoderErrorKind::InvalidInput, "Truncated sample")
        .with_requirement("Two full rows")
        .with_audit_id(88)
        .validated();
    assert_eq!(error.kind(), EncoderErrorKind::InvalidInput);
    assert_eq!(error.reason(), "Truncated sample");
    assert_eq!(error.requirement(), Some("Two full rows"));
    let warning = error.warning(
        "submit",
        FailureAction::FailOperation,
        "Dropped a frame",
        "Skipped input",
    );
    assert_eq!(warning.audit_id, error.audit_id());
    assert_eq!(warning.reason, "Truncated sample Required: Two full rows");
    assert!(
        EncoderError::new(EncoderErrorKind::Failed, "bad\nline")
            .with_requirement("bad\nline")
            .validated()
            .requirement()
            .is_none()
    );
    let logger = Logger::new(|_| Ok(()));
    assert!(matches!(
        check_control_reply(
            Ok(ControlResult::Applied),
            &mut Decision::fulfilled(),
            &logger
        ),
        Ok(ControlResult::Applied)
    ));
    assert!(
        check_control_reply(
            Ok(ControlResult::Unsupported),
            &mut Decision::fulfilled(),
            &logger
        )
        .is_err()
    );
    json!([
        metadata.max_content_light_level,
        metadata.max_frame_average_light_level,
        warning.audit_id,
        frame()
    ])
}
