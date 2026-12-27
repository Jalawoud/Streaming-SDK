//! Native entry point for SDLActivity. No command shell or child process.
#![cfg(target_os = "android")]

use standalone_client::{SAMPLE, open};
use std::ffi::{c_char, c_int};
use streaming_sdk::{Result, catalog};

fn play() -> Result<()> {
    let mut client = open(true)?;
    client.call(catalog::METHOD_CLIENT_PLAY_FIXTURE_BYTES, SAMPLE)?;
    client.close()
}

/// SDLActivity invokes this function on its SDL main thread.
#[unsafe(no_mangle)]
pub extern "C" fn SDL_main(_argc: c_int, _argv: *mut *mut c_char) -> c_int {
    match play() {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("Playback failed. {error}");
            1
        }
    }
}
