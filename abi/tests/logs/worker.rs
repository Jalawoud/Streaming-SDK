//! Test worker loaded by the Python host, linked to the same SDK shared library.
use streaming_sdk::{logs, sys};

#[unsafe(no_mangle)]
pub extern "C" fn log_from_rust() -> i32 {
    let logger = match logs::diagnostic_logger("rust") {
        Ok(logger) => logger,
        Err(error) => return error.code,
    };
    let Ok(worker) = std::thread::Builder::new()
        .spawn(move || logger.log_warning("Device unavailable", "Device busy", "Using fallback"))
    else {
        return sys::STREAMING_FAILED as i32;
    };
    match worker.join() {
        Ok(Ok(())) => sys::STREAMING_OK as i32,
        Ok(Err(error)) => error.code,
        Err(_) => sys::STREAMING_PANIC as i32,
    }
}
