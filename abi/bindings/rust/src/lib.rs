//! Rust bindings to the Streaming SDK. See [`Endpoint`] for thread ownership
//! and [`sys`] for raw declarations generated from streaming_sdk.h.

use std::ffi::c_void;
use std::ptr::{self, NonNull};

mod callback;
/// Domain, method, prefix and capability names generated from the SDK contracts.
pub mod catalog;
#[cfg(feature = "json")]
pub mod interfaces;
#[cfg(feature = "json")]
pub mod logs;
#[cfg(feature = "json")]
pub mod reporting;
mod resources;
pub mod scoped;
mod shared;
#[cfg(windows)]
mod windows;
pub use resources::{service, view_bytes, with_native_view};
pub use shared::Shared;
pub mod presentation;
/// Raw ABI. Callers must obey the lifetime and threading rules in streaming_sdk.h.
#[allow(non_camel_case_types)]
pub mod sys;
use sys::*;

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Error {
    pub code: i32,
    pub message: String,
}

impl Error {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn invalid(message: impl Into<String>) -> Self {
        Self::new(STREAMING_INVALID as i32, message)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Streaming SDK error {} ({})", self.code, self.message)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

pub fn abi_version() -> u32 {
    // SAFETY: No arguments or preconditions.
    unsafe { streaming_abi_version() }
}

fn bytes(slice: &[u8]) -> streaming_bytes {
    streaming_bytes {
        data: slice.as_ptr(),
        len: slice.len(),
    }
}

// SAFETY: For nonzero length, the caller supplies a readable span valid for 'a.
unsafe fn borrowed<'a>(span: streaming_bytes) -> &'a [u8] {
    if span.len == 0 {
        &[]
    } else {
        // SAFETY: Guaranteed by the caller.
        unsafe { std::slice::from_raw_parts(span.data, span.len) }
    }
}

unsafe extern "C" fn collect(context: *mut c_void, value: streaming_bytes) {
    // SAFETY: open/call borrow this output slot exclusively for the synchronous
    // call. The SDK lends the bytes only for the duration of this callback.
    unsafe { *context.cast::<Option<Vec<u8>>>() = Some(borrowed(value).to_vec()) }
}

fn check(code: i32, output: &mut Option<Vec<u8>>) -> Result<()> {
    if code == STREAMING_OK as i32 {
        return Ok(());
    }
    let diagnostic = output.take().unwrap_or_default();
    Err(Error::new(code, String::from_utf8_lossy(&diagnostic)))
}

#[cfg(feature = "json")]
fn decode_json<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    serde_json::from_slice(bytes).map_err(|e| Error::new(STREAMING_FAILED as i32, e.to_string()))
}

/// A thread-affine SDK endpoint. Drop closes it automatically. Use [Self::close]
/// when cleanup errors must be observed. Peer callbacks may run on other threads.
///
/// ```compile_fail
/// let endpoint = streaming_sdk::Endpoint::open("bridge", b"{}").unwrap();
/// std::thread::spawn(move || drop(endpoint));
/// ```
#[derive(Debug)]
pub struct Endpoint(Option<NonNull<streaming_endpoint>>);

impl Endpoint {
    /// An empty configuration selects the domain defaults.
    pub fn open(domain: &str, config: &[u8]) -> Result<Self> {
        Self::start(domain, config, None)
    }

    /// The SDK retains the callback while registered. Peers run synchronously
    /// on the caller's thread and must be able to handle concurrent requests.
    pub fn open_with(
        domain: &str,
        config: &[u8],
        peer: impl Fn(&str, &[u8]) -> Result<Vec<u8>> + Send + Sync + 'static,
    ) -> Result<Self> {
        let registration = callback::Registration::new(peer);
        Self::start(domain, config, Some(&registration.0))
    }

    fn start(domain: &str, config: &[u8], peer: Option<&streaming_peer>) -> Result<Self> {
        // SAFETY: Inputs live through open. The SDK copies the peer table and
        // retains the context before returning a live registration.
        Self::open_result(|out, writer| unsafe {
            streaming_open_v1(
                bytes(domain.as_bytes()),
                bytes(config),
                peer.map_or(ptr::null(), ptr::from_ref),
                out,
                Some(collect),
                writer,
            )
        })
    }

    fn open_result(
        init: impl FnOnce(*mut *mut streaming_endpoint, *mut c_void) -> i32,
    ) -> Result<Self> {
        if abi_version() != STREAMING_ABI_V1 {
            return Err(Error::new(
                STREAMING_UNSUPPORTED as i32,
                "incompatible SDK ABI",
            ));
        }
        let mut handle = ptr::null_mut();
        let mut diagnostic: Option<Vec<u8>> = None;
        let code = init(&mut handle, ptr::from_mut(&mut diagnostic).cast());
        check(code, &mut diagnostic)?;
        let handle = NonNull::new(handle)
            .ok_or_else(|| Error::new(STREAMING_FAILED as i32, "missing SDK handle"))?;
        Ok(Self(Some(handle)))
    }

    fn handle(&mut self) -> Result<NonNull<streaming_endpoint>> {
        self.0.ok_or_else(|| Error::invalid("closed endpoint"))
    }

    /// Call a domain operation without transforming its payload.
    pub fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let handle = self.handle()?;
        let mut output: Option<Vec<u8>> = None;
        // SAFETY: NonNull prevents Send and Sync, and exclusive access prevents
        // concurrent calls. All buffers and the output slot outlive this call.
        let code = unsafe {
            streaming_call_v1(
                handle.as_ptr(),
                bytes(method.as_bytes()),
                bytes(input),
                Some(collect),
                ptr::from_mut(&mut output).cast(),
            )
        };
        check(code, &mut output)?;
        output.ok_or_else(|| Error::new(STREAMING_FAILED as i32, "missing SDK reply"))
    }

    /// Encode and decode a JSON control operation. A unit value encodes as JSON
    /// `null`. Use [Self::call_json_empty] for an empty request.
    #[cfg(feature = "json")]
    pub fn call_json<T: serde::de::DeserializeOwned>(
        &mut self,
        method: &str,
        input: &impl serde::Serialize,
    ) -> Result<T> {
        let data = serde_json::to_vec(input).map_err(|e| Error::invalid(e.to_string()))?;
        decode_json(&self.call(method, &data)?)
    }

    /// Send zero bytes and decode the JSON reply. Use [Self::call] for binary replies.
    #[cfg(feature = "json")]
    pub fn call_json_empty<T: serde::de::DeserializeOwned>(&mut self, method: &str) -> Result<T> {
        decode_json(&self.call(method, b"")?)
    }

    /// Close once. Only OK and PANIC consume the handle. Other errors allow a retry.
    pub fn close(&mut self) -> Result<()> {
        let Some(handle) = self.0.take() else {
            return Ok(());
        };
        // SAFETY: The handle is live and exclusively owned on its opening thread.
        let code = unsafe { streaming_close_v1(handle.as_ptr()) };
        if code == STREAMING_OK as i32 {
            return Ok(());
        }
        if code != STREAMING_PANIC as i32 {
            self.0 = Some(handle);
        }
        Err(Error::new(code, "SDK close failed"))
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        let _ = self.close();
    }
}
