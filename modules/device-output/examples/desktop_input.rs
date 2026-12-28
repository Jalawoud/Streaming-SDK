//! Build on Windows with cargo build --release -p streaming-host-device-output --example desktop_input.
#![allow(unsafe_code)]

/// # Safety
/// The caller lends a valid, aligned v1 event for the duration of the call.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn streaming_desktop_input_v1(
    event: *const streaming_host_device_output::desktop::Event,
) -> u32 {
    // SAFETY: The embedding host retains and initializes the record.
    unsafe { event.as_ref() }.map_or(0, streaming_host_device_output::desktop::submit)
}
