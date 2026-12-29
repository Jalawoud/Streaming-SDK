//! Optional encoder contributions. Codec, device, bitrate and frame
//! ownership stay with the host. A provider can ignore unsupported hints.
use crate::{
    participation::{Encoded, Region},
    session::StreamInfo,
};

/// One contribution per approved worker per PLAY. The host resolves the
/// first live value for each flag and at most sixteen distinct regions.
/// The region is fixed for this PLAY and checked against each actual input.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields)
)]
pub struct EncoderPlan {
    pub low_latency: Option<bool>,
    pub intra_refresh: Option<bool>,
    pub region: Option<Region>,
}

impl EncoderPlan {
    /// Reject an invalid region together with the rest of its contribution.
    pub fn matches(&self, stream: &StreamInfo) -> bool {
        self.region
            .is_none_or(|r| r.fits(stream.width, stream.height))
    }
}

/// Metadata for a single completed access unit. Sequence numbers may have
/// gaps when workers are busy. This is not a delivery acknowledgement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields)
)]
pub struct EncoderObservation {
    pub stream: StreamInfo,
    pub unit: Encoded,
}

/// Metadata only. Attempt counts restart when the host replaces its capture
/// source. Notifications are best effort and may have gaps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields)
)]
pub struct CaptureObservation {
    pub stream: StreamInfo,
    pub attempt: u64,
    pub status: CaptureStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields, rename_all = "snake_case")
)]
pub enum CaptureStatus {
    Frame {
        width: u32,
        height: u32,
        sequence: u64,
        timestamp_ns: u64,
    },
    Idle,
    Failed,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regions_fit_without_wraparound_or_extreme_quality_changes() {
        let r = Region {
            x: 10,
            y: 5,
            width: 90,
            height: 45,
            qp_delta: -12,
        };
        assert!(r.fits(100, 50));
        assert!(Region { qp_delta: 12, ..r }.fits(100, 50));
        assert!(!Region { qp_delta: -13, ..r }.fits(100, 50));
        assert!(!Region { qp_delta: 13, ..r }.fits(100, 50));
        assert!(!Region { x: u32::MAX, ..r }.fits(100, 50));
        assert!(
            !Region {
                width: u32::MAX,
                ..r
            }
            .fits(100, 50)
        );
        assert!(!Region { height: 0, ..r }.fits(100, 50));
        assert!(!r.fits(99, 50));
        assert!(!r.fits(100, 49));
    }

    #[cfg(feature = "json")]
    #[test]
    fn encoder_plan_never_selects_a_device_or_codec() {
        for input in [
            r#"{"device":"capture0"}"#,
            r#"{"codec":"H264"}"#,
            r#"{"intra_refresh":1}"#,
        ] {
            assert!(serde_json::from_str::<EncoderPlan>(input).is_err());
        }
    }
}
