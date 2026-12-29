//! Trusted PLAY-scoped registrations. All fields are optional.
use crate::{
    cooperative::{Observers, Point, Transform},
    encoder::{EncoderConfig, EncoderFrame},
    session::{StreamInfo, processing::LaunchPlan},
};

/// Only settings the host delegates. Neither codec negotiation nor device
/// selection can be overwritten through this callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    LowLatency,
    IntraRefresh,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields)
)]
pub struct Encoded {
    pub sequence: u64,
    pub timestamp_ns: u64,
    pub bytes: usize,
    pub keyframe: bool,
}
#[derive(Clone, Copy, Debug)]
pub struct Picture {
    pub stream: StreamInfo,
    pub sequence: u64,
    pub width: u32,
    pub height: u32,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields)
)]
pub struct Region {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    /// Negative values ask for higher quality. Codec support is optional.
    pub qp_delta: i8,
}

impl Region {
    /// Check against the actual encoder input before offering this hint.
    pub const fn fits(&self, width: u32, height: u32) -> bool {
        self.width > 0
            && self.height > 0
            && self.x <= width
            && self.y <= height
            && self.width <= width - self.x
            && self.height <= height - self.y
            && self.qp_delta >= -12
            && self.qp_delta <= 12
    }
}
#[derive(Default)]
pub struct HostHooks {
    pub encoder_configure: Point<Setting, StreamInfo, bool>,
    pub encoder_observe: Observers<u32, Encoded>,
    pub encoder_roi: Point<u32, Picture, Region>,
    pub application_launch_transform: Transform<u32, LaunchPlan>,
}
impl HostHooks {
    pub fn configure(&self, info: &StreamInfo, config: &mut EncoderConfig) {
        for (key, target) in [
            (Setting::LowLatency, &mut config.low_latency),
            (Setting::IntraRefresh, &mut config.intra_refresh),
        ] {
            if let Some(value) = self.encoder_configure.first(&key, info, |_| true) {
                *target = value
            }
        }
    }
    pub fn regions(&self, stream: StreamInfo, frame: &EncoderFrame) -> Vec<Region> {
        let (width, height) = frame.dimensions();
        let info = Picture {
            stream,
            width,
            height,
            sequence: frame.sequence(),
        };
        self.encoder_roi
            .fold(&stream.app_id, &info, Vec::new(), |mut out, _, r| {
                if out.len() < 16 && r.fits(width, height) && !out.contains(&r) {
                    out.push(r);
                }
                out
            })
    }
}
