//! Desktop and SDLActivity share one application identity and sample asset.
//! The embedded runtime only supplies C symbols to the Rust binding.
extern crate streaming_abi as _;

use serde_json::json;
use streaming_sdk::{Endpoint, Result, catalog};

pub const SAMPLE: &[u8] = include_bytes!("../../../runtime/assets/sweep-720p.h264au");

pub fn open(sdl_activity: bool) -> Result<Endpoint> {
    let config = json!({
        "name": "Standalone Player",
        "id": "standalone-client",
        "version": env!("CARGO_PKG_VERSION"),
        "android": sdl_activity,
    });
    Endpoint::open(catalog::DOMAIN_CLIENT, config.to_string().as_bytes())
}

#[cfg(all(test, not(target_os = "android")))]
#[test]
fn sdl_activity_requires_android() {
    assert_eq!(
        open(true).unwrap_err().code,
        streaming_sdk::sys::STREAMING_UNSUPPORTED as i32
    );
}
