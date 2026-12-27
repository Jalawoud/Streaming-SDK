//! Native host and plugin support for the Vibeshine v1 C ABI.
//!
//! The public header is the source of truth. The runtime owns validation,
//! instance lifetime and dispatch. Admission and grants belong to the host.
pub mod bindings;
mod loader;
mod runtime;
mod validate;

/// Raw C ABI. Prefer [bindings] for Rust callers.
#[allow(non_camel_case_types)]
pub mod ffi {
    include!("raw.rs");
    pub use crate::runtime::*;
}
