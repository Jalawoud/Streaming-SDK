use super::{Error, Result, borrowed, bytes, sys::*};
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

pub(super) struct Registration(pub streaming_peer);

impl Registration {
    pub fn new<F>(peer: F) -> Self
    where
        F: Fn(&str, &[u8]) -> Result<Vec<u8>> + Send + Sync + 'static,
    {
        Self(streaming_peer {
            version: STREAMING_ABI_V1,
            size: size_of::<streaming_peer>() as u32,
            context: Arc::into_raw(Arc::new(peer)).cast_mut().cast(),
            invoke: Some(invoke::<F>),
            retain: Some(retain::<F>),
            release: Some(release::<F>),
        })
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        // SAFETY: Release the initial reference, including on registration failure.
        unsafe { self.0.release.unwrap()(self.0.context) }
    }
}

pub(super) unsafe extern "C" fn retain<F>(context: *mut c_void) {
    // SAFETY: The registration or a previous retain keeps the original Arc live.
    unsafe { Arc::increment_strong_count(context.cast::<F>()) }
}

pub(super) unsafe extern "C" fn release<F>(context: *mut c_void) {
    // SAFETY: Each release balances one registration or retain. A user-defined
    // Drop may panic, including while dropping the panic payload itself.
    if let Err(payload) =
        catch_unwind(|| unsafe { Arc::decrement_strong_count(context.cast::<F>()) })
    {
        dispose(payload);
    }
}

unsafe extern "C" fn invoke<F>(
    context: *mut c_void,
    method: streaming_bytes,
    input: streaming_bytes,
    write: streaming_write,
    writer: *mut c_void,
) -> i32
where
    F: Fn(&str, &[u8]) -> Result<Vec<u8>> + Send + Sync + 'static,
{
    let Some(write) = write else {
        return STREAMING_INVALID as i32;
    };
    let result = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: The SDK retains the concrete Arc for every invocation and
        // both spans remain valid until this call returns.
        let (peer, method, input) =
            unsafe { (&*context.cast::<F>(), borrowed(method), borrowed(input)) };
        let method =
            std::str::from_utf8(method).map_err(|_| Error::invalid("invalid callback method"))?;
        peer(method, input)
    }));
    let (status, output) = match result {
        Ok(Ok(data)) => (STREAMING_OK as i32, data),
        Ok(Err(Error { code: 0, .. })) => (STREAMING_INVALID as i32, b"zero error status".to_vec()),
        Ok(Err(error)) => (error.code, error.message.into_bytes()),
        Err(payload) => {
            dispose(payload);
            (STREAMING_PANIC as i32, b"Rust callback panicked".to_vec())
        }
    };
    // SAFETY: The SDK supplies a synchronous writer and a live context.
    unsafe { write(writer, bytes(&output)) };
    status
}

// Avoid leaking an ordinary panic payload. A second panic must never unwind
// through a C frame, even if a malicious destructor keeps panicking.
pub(super) fn dispose(payload: Box<dyn std::any::Any + Send>) {
    if let Err(second) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
        std::mem::forget(second);
    }
}
