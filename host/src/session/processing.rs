//! Bounded, independently approved processing for a single PLAY.
//! An operation can abstain with Ok(None). The broker binds the result to
//! that signed worker and its layers. A plan never provides raw device or
//! process access, and cannot change the selected application or endpoint.

mod audio;
mod encoder;
mod gamepad;
mod input;
mod launch;

pub use audio::AudioPlan;
pub use encoder::{CaptureObservation, CaptureStatus, EncoderObservation, EncoderPlan};
pub use gamepad::GamepadPlan;
pub use input::InputPlan;
pub use launch::LaunchPlan;

#[cfg(feature = "interfaces")]
use super::StreamInfo;
#[cfg(feature = "interfaces")]
use crate::interfaces::extensions::Hook;

/// Stereo PCM gain on the authorized audio stream before Opus.
#[cfg(feature = "interfaces")]
pub const AUDIO_PLAN: Hook<StreamInfo, Option<AudioPlan>> = Hook::new("session.audio_plan.v1");
/// Relative pointer motion only. The host still checks each input grant.
#[cfg(feature = "interfaces")]
pub const INPUT_PLAN: Hook<StreamInfo, Option<InputPlan>> = Hook::new("session.input_plan.v1");
/// Stick and feedback limits for selected local slots on this stream.
#[cfg(feature = "interfaces")]
pub const GAMEPAD_PLAN: Hook<StreamInfo, Option<GamepadPlan>> =
    Hook::new("session.gamepad_plan.v1");
/// Hints for the authorized game process on a fresh launch.
#[cfg(feature = "interfaces")]
pub const LAUNCH_PLAN: Hook<StreamInfo, Option<LaunchPlan>> = Hook::new("session.launch_plan.v1");
/// Request independently revocable encoder hints for the selected PLAY.
#[cfg(feature = "interfaces")]
pub const ENCODER_PLAN: Hook<StreamInfo, Option<EncoderPlan>> =
    Hook::new("session.encoder_plan.v1");
/// Best-effort notifications after encoding. No frame contents cross IPC.
#[cfg(feature = "interfaces")]
pub const ENCODER_OBSERVE: Hook<EncoderObservation, ()> = Hook::new("session.encoder_observe.v1");
/// A host-owned capture attempt settled. No image, target identity or device access.
#[cfg(feature = "interfaces")]
pub const CAPTURE_OBSERVE: Hook<CaptureObservation, ()> = Hook::new("session.capture_observe.v1");

#[cfg(feature = "interfaces")]
mod samples;
#[cfg(feature = "interfaces")]
pub use samples::{
    GamepadControl, GamepadFilter, GamepadObservation, HapticEffect, HapticsObservation,
    PcmObservation,
};

/// Optional signed User observation of stereo samples. Independent of AUDIO_PLAN.
#[cfg(feature = "interfaces")]
pub const PCM_OBSERVE: Hook<PcmObservation, ()> = Hook::new("session.pcm_observe.v1");
/// Optional signed User observation of translated local controller events.
#[cfg(feature = "interfaces")]
pub const GAMEPAD_OBSERVE: Hook<GamepadObservation, ()> = Hook::new("session.gamepad_observe.v1");

/// The provider may request suppression for specific buttons on its assigned
/// controller slots. No event is disclosed by this operation.
#[cfg(feature = "interfaces")]
pub const GAMEPAD_FILTER: Hook<StreamInfo, Option<GamepadFilter>> =
    Hook::new("session.gamepad_filter.v1");

/// Read-only, best-effort rumble and PCM from the approved feedback route.
#[cfg(feature = "interfaces")]
pub const HAPTICS_OBSERVE: Hook<HapticsObservation, ()> = Hook::new("session.haptics_observe.v1");

/// Each signed stage may replace the samples of an authorized stereo
/// fragment before the host applies any channel limits. Return the same
/// number of frames or None to keep this stage's entire input packet.
#[cfg(feature = "interfaces")]
pub const PCM_FILTER: Hook<PcmObservation, Option<Vec<[i16; 2]>>> =
    Hook::new("session.pcm_filter.v1");
