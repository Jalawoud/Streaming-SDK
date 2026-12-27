//! Owned Rust values and call-scoped borrows over the same ABI used by C hosts.
//!
//! [`Host`] runs one trusted instance. [`Plugin`] supports both embedded use
//! and export via [`crate::export_plugin!`]. Each call carries its own outcome.
//! Deliver changed outcomes to the host logger before choosing a fallback.
//! Only the host can determine stream policy.

mod host;
mod media;
mod model;
mod plugin;
mod service;

pub use host::{Factory, Host, TrustedLibrary};
pub use media::{Capabilities, Media, Plane, RawFormat};
pub use model::{
    BitDepth, Chroma, Codec, Completion, Diagnostic, Error, Outcome, Phase, PixelFormat, Plan,
    Reply, Status, Stream,
};
pub use plugin::Plugin;
#[doc(hidden)]
pub use plugin::export;
pub use service::{Request, Service, Services};
