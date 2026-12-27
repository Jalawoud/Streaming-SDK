use super::{Endpoint, Error, Result, bytes, callback, check, collect, sys::*};
use std::ffi::c_void;
use std::ptr;
use std::sync::Arc;

impl Endpoint {
    /// Install an immutable copy of the bytes, replacing any existing slot.
    pub fn bind_bytes(&mut self, name: &str, data: &[u8]) -> Result<()> {
        let storage = Arc::new(data.to_vec());
        // SAFETY: The Vec allocation stays stable until the last Arc drops.
        // The SDK only reads the bytes. Empty Vec has a non-null sentinel.
        unsafe {
            self.bind_native(
                name,
                "bytes",
                storage.as_ptr().cast(),
                storage.len(),
                storage,
            )
        }
    }

    /// Pin an application-owned native resource. Use length zero for an opaque
    /// handle. The SDK may hold the owner beyond unbind or endpoint closure.
    ///
    /// # Safety
    /// Only register trusted resources. The non-null address, length, layout,
    /// access permissions and synchronization must satisfy the exact domain
    /// and kind contract for every use, on any thread, until the last pin is
    /// released. The owner must keep the storage, device and code alive.
    /// Never interpret serialized input or a borrowed view as a registration.
    pub unsafe fn bind_native<T: Send + Sync + 'static>(
        &mut self,
        name: &str,
        kind: &str,
        address: *const c_void,
        len: usize,
        owner: Arc<T>,
    ) -> Result<()> {
        let resource = streaming_resource {
            version: STREAMING_ABI_V1,
            size: size_of::<streaming_resource>() as u32,
            kind: bytes(kind.as_bytes()),
            address,
            len,
            context: Arc::into_raw(owner).cast_mut().cast(),
            retain: Some(callback::retain::<T>),
            release: Some(callback::release::<T>),
        };
        // SAFETY: The caller guarantees the kind and lifetime contract.
        // The SDK retains its own pin on success. Release our initial reference
        // in both cases, using the same unwind barrier as native release.
        let result = unsafe { self.bind(name, &resource) };
        unsafe { callback::release::<T>(resource.context) };
        result
    }

    /// Remove the named slot. Any ongoing uses retain their own pins.
    pub fn unbind(&mut self, name: &str) -> Result<()> {
        // SAFETY: A null table unbinds the slot.
        unsafe { self.bind(name, ptr::null()) }
    }

    unsafe fn bind(&mut self, name: &str, resource: *const streaming_resource) -> Result<()> {
        let handle = self.handle()?;
        let mut diagnostic: Option<Vec<u8>> = None;
        // SAFETY: The caller supplies null or a valid resource table, and
        // the endpoint is exclusively borrowed on its opening thread.
        let code = unsafe {
            streaming_bind_v1(
                handle.as_ptr(),
                bytes(name.as_bytes()),
                resource,
                Some(collect),
                ptr::from_mut(&mut diagnostic).cast(),
            )
        };
        check(code, &mut diagnostic)
    }
}

/// Copy a byte view granted to the current synchronous peer callback.
pub fn view_bytes(name: &str) -> Result<Vec<u8>> {
    // SAFETY: The SDK reserves "bytes" for initialized read-only spans and
    // keeps them valid through this callback. Copy before invoking user code.
    unsafe {
        with_native_view(name, "bytes", |address, len| {
            std::slice::from_raw_parts(address.cast::<u8>(), len).to_vec()
        })
    }
}

/// Inspect an opaque view granted to this callback, matching its exact kind.
///
/// # Safety
/// Observe the domain's type and synchronization requirements. Finish all
/// use on this thread before returning. Never retain, transfer, close or
/// register the borrowed pointer or a derived handle, even on error paths.
pub unsafe fn with_native_view<R>(
    name: &str,
    kind: &str,
    inspect: impl FnOnce(*const c_void, usize) -> R,
) -> Result<R> {
    let mut out = streaming_view {
        address: ptr::null(),
        len: 0,
    };
    // SAFETY: Both inputs and the output slot remain live until return.
    let code =
        unsafe { streaming_view_v1(bytes(name.as_bytes()), bytes(kind.as_bytes()), &mut out) };
    if code != STREAMING_OK as i32 {
        return Err(Error::new(code, "view unavailable"));
    }
    if out.address.is_null() || out.len > isize::MAX as usize {
        return Err(Error::invalid("invalid SDK view"));
    }
    Ok(inspect(out.address, out.len))
}

/// Invoke a service granted for this thread's current peer callback.
pub fn service(method: &str, input: &[u8]) -> Result<Vec<u8>> {
    let mut output: Option<Vec<u8>> = None;
    // SAFETY: The SDK checks the active callback scope. All buffers and
    // the output slot remain live until synchronous dispatch completes.
    let code = unsafe {
        streaming_service_v1(
            bytes(method.as_bytes()),
            bytes(input),
            Some(collect),
            ptr::from_mut(&mut output).cast(),
        )
    };
    check(code, &mut output)?;
    output.ok_or_else(|| Error::new(STREAMING_FAILED as i32, "missing service reply"))
}
