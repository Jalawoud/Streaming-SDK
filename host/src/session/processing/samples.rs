//! Read-only, best-effort observations. Register with session::worker::add_observer.
//! A gap is data loss. Never use reports to drive a device or enforce policy.
use super::StreamInfo;
use serde::{Deserialize, Serialize};

/// One post-effect, pre-Opus fragment of the authorized desktop mix. Ordered
/// stereo pairs at 48 kHz. The mix can contain audio from other applications.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PcmObservation {
    pub stream: StreamInfo,
    /// Zero-based sample frame offset in this PLAY, including dropped blocks.
    pub first_frame: u64,
    pub samples: Vec<[i16; 2]>,
}

impl PcmObservation {
    /// Fits the fixed 2048-byte hook budget even with full-width signed values.
    pub const MAX_FRAMES: usize = 80;
}

/// One translated event at the authorized controller boundary. Never includes
/// a presence mask, device identifier, key, pointer, raw report or feedback.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GamepadObservation {
    pub stream: StreamInfo,
    /// One-based, per local slot and PLAY.
    pub sequence: u64,
    pub slot: u8,
    pub control: GamepadControl,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum GamepadControl {
    State {
        buttons: u32,
        triggers: [u8; 2],
        sticks: [[i16; 2]; 2],
    },
    Button {
        usage: u16,
        pressed: bool,
    },
    Axis {
        usage: u16,
        value: i16,
    },
}
