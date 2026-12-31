//! Register read-only reports with add_observer, controller masks with add_plan and PCM replacements with add_pcm_filter.
//! A gap is data loss. Never use reports to drive a device or enforce policy.
use super::StreamInfo;
use serde::{Deserialize, Serialize};

/// A fragment of the authorized desktop mix. PCM_FILTER receives the input
/// before host plans. PCM_OBSERVE sees the final pre-Opus result. Ordered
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

/// Suppress presses, never releases. The host combines independently approved
/// masks by union and keeps all connection, presence and axis fields intact.
/// Empty slot selections and empty requests are invalid. The two mask formats
/// are independent because HID usage numbers are not Moonlight button bits.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GamepadFilter {
    /// Client-local slots 0..=15, restricted to the approved assignment.
    pub slots: u16,
    /// Bit mask in a complete Moonlight controller-state report.
    pub state_buttons: u32,
    /// Bit n selects one-based button usage n+1 on the translated HID page 9.
    pub button_usages: u32,
}

/// One feedback effect for an approved controller. A 5 ms stereo packet
/// arrives as three fragments with the same sequence and different offsets.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HapticsObservation {
    pub stream: StreamInfo,
    pub sequence: u64,
    pub slot: u8,
    pub effect: HapticEffect,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum HapticEffect {
    Rumble {
        low: u16,
        high: u16,
    },
    /// 48 kHz stereo pairs. Offsets are in frames within this packet.
    Pcm {
        first_frame: u16,
        samples: Vec<[i16; 2]>,
    },
}
