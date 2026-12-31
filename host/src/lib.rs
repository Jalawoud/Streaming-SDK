#![doc = include_str!("../README.md")]

pub mod application;
pub mod audio;
#[cfg(feature = "interfaces")]
pub mod client;
#[cfg(all(feature = "worker", any(target_os = "linux", windows)))]
pub mod cpu_processor;
pub mod drivers;
pub mod encoder;
pub mod frame_limiter;
#[cfg(all(feature = "worker", target_os = "linux"))]
pub mod frame_processor;
#[cfg(all(feature = "worker", any(target_os = "linux", windows)))]
pub mod gpu;
pub mod hooks;
#[cfg(all(feature = "worker", any(target_os = "linux", windows)))]
pub mod isolated;
// Keep contracts shared with the viewer inside the standalone worker archive.
#[path = "../shared/launch.rs"]
pub mod launch;

pub mod library;
pub mod lifecycle;
pub mod logging;
pub mod network;
pub mod outcome;
#[cfg(feature = "interfaces")]
pub mod privileges;
pub mod rtsp;
pub mod session;
#[cfg(feature = "json")]
pub mod settings;
pub mod state;
pub mod stream;
pub mod trace;

#[cfg(feature = "interfaces")]
pub mod interfaces;
#[cfg(all(feature = "worker", any(target_os = "linux", windows)))]
#[cfg_attr(windows, path = "worker_channels/windows.rs")]
mod worker_channels;
#[cfg(feature = "worker")]
mod worker_frame;

/// Native consumer's host-provisioned state and plugin-interface capabilities.
#[cfg(feature = "worker")]
pub use state::worker::WorkerState as Worker;

/// GitHub dependencies and per-operation ownership.
#[cfg(feature = "interfaces")]
#[path = "../shared/plugins.rs"]
pub mod plugins;

#[path = "../shared/cooperative.rs"]
pub mod cooperative;
pub mod participation;
