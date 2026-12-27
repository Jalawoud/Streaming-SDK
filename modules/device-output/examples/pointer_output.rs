//! Build with cargo build --release -p streaming-device-output --example pointer_output
#![allow(unsafe_code)]
#[cfg(any(windows, target_os = "linux"))]
use streaming_device_output::{
    Request,
    platform::{Response, convert},
};

/// # Safety
/// The caller lends separate, aligned request and output records for this call.
#[cfg(any(windows, target_os = "linux"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn streaming_pointer_output_v1(
    input: *const Request,
    output: *mut Response,
) -> i32 {
    if input.is_null() || output.is_null() {
        return -1;
    }
    // SAFETY: The v1 host owns both records until this function returns.
    let Some(value) = convert(unsafe { &*input }) else {
        return -1;
    };
    // SAFETY: Output is a writable, aligned record belonging to this call.
    unsafe { output.write(value) };
    0
}
