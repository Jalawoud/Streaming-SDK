//! Windows provider for the installed VHF driver, bundled protocol v2.
#![allow(unsafe_code)]
#![cfg(windows)]
use streaming_host_device_output::vhf;

/// # Safety
/// The host supplies one writable slot and owns any returned handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn streaming_vhf_open_v1(index: u32, out: *mut usize) -> i32 {
    // SAFETY: This export forwards the exact v1 argument contract.
    unsafe { vhf::open(index, out) }
}

/// # Safety
/// Close a handle from streaming_vhf_open_v1 once, after all exchanges.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn streaming_vhf_close_v1(handle: usize) {
    // SAFETY: This export forwards the exact v1 argument contract.
    unsafe { vhf::close(handle) }
}

/// # Safety
/// The caller owns the handle and lends separate input/output records and
/// a writable result count for the synchronous request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn streaming_vhf_exchange_v1(
    handle: usize,
    function: u32,
    request: *const u8,
    request_size: u32,
    reply: *mut u8,
    reply_size: u32,
    written: *mut u32,
) -> i32 {
    // SAFETY: This export forwards the exact v1 argument contract.
    unsafe {
        vhf::exchange(
            handle,
            function,
            request,
            request_size,
            reply,
            reply_size,
            written,
        )
    }
}
