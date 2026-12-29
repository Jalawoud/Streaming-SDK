//! Compile the player's decision and validation code using only the Rust
//! standard library. No playback, pairing or launch transport is linked.
//! This source can be a standalone library or a module in a plugin.
#![forbid(unsafe_code)]

#[path = "control/snapshot.rs"]
mod control;
#[path = "video/mode.rs"]
mod mode;

pub use control::{Activity, Result, Server, SessionAction};
pub use mode::{DecoderPolicy, Mode, Presentation, Ullm, WindowMode};

// Share the player's existing mode layout tests too.
#[cfg(test)]
#[path = "video/profile.rs"]
pub mod profile;
