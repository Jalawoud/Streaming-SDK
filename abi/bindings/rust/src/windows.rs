//! Trusted Windows application-launch registration.

use super::{Endpoint, Error, Result, borrowed, bytes, callback, sys::*};
use std::{
    ffi::c_void,
    os::windows::io::{IntoRawHandle, OwnedHandle},
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
    sync::{Arc, Mutex},
};

type Create = Box<dyn FnOnce(u32, &str, &[u8]) -> Option<OwnedHandle> + Send>;

struct Launch {
    table: streaming_application_launch,
    _policy: Arc<[u8]>,
    _create: Arc<Mutex<Option<Create>>>,
}

// SAFETY: Each raw field points into one of the immutable Arc allocations
// held by this registration. Callback consumption is serialized by the mutex.
// The SDK can release the owner on any thread, so Create must be Send.
unsafe impl Send for Launch {}
unsafe impl Sync for Launch {}

unsafe extern "C" fn create(
    context: *mut c_void,
    app_id: u32,
    rendezvous: streaming_bytes,
    options: streaming_bytes,
) -> *mut c_void {
    let result = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: The SDK pins the table and its context for the call and
        // lends both spans only for this synchronous invocation.
        let slot = unsafe { &*context.cast::<Mutex<Option<Create>>>() };
        let launch = slot.lock().ok()?.take()?;
        let rendezvous = std::str::from_utf8(unsafe { borrowed(rendezvous) }).ok()?;
        launch(app_id, rendezvous, unsafe { borrowed(options) })
    }));
    match result {
        Ok(Some(process)) => process.into_raw_handle(),
        Ok(None) => ptr::null_mut(),
        Err(payload) => {
            callback::dispose(payload);
            ptr::null_mut()
        }
    }
}

impl Endpoint {
    /// Register one trusted application launch. The callback receives the
    /// application ID, rendezvous (empty for a regular app) and normalized
    /// options as JSON bytes. Return None on failure. A panic with unwinding
    /// enabled also fails the launch. Neither case allows a second invocation.
    ///
    /// # Safety
    /// The embedding host must authorize this immutable policy and the
    /// registered application job. Recheck live authorization in the callback
    /// and consume the grant exactly once, even across endpoint restarts.
    /// Launch only a trusted local command under the approved standard-user
    /// identity, apply the authorized options, attach the process to the job,
    /// clean up partial failures and transfer only a real owned process handle.
    /// Remote or plugin-supplied registrations are forbidden. See
    /// streaming_application.h and application.md for the full contract.
    pub unsafe fn bind_windows_launch(
        &mut self,
        policy: &str,
        launch: impl FnOnce(u32, &str, &[u8]) -> Option<OwnedHandle> + Send + 'static,
    ) -> Result<()> {
        if policy.len() > 65536 {
            return Err(Error::invalid("launch policy exceeds 65536 bytes"));
        }
        let policy = Arc::<[u8]>::from(policy.as_bytes());
        let launch = Arc::new(Mutex::new(Some(Box::new(launch) as Create)));
        let table = streaming_application_launch {
            version: STREAMING_ABI_V1,
            size: size_of::<streaming_application_launch>() as u32,
            context: Arc::as_ptr(&launch).cast_mut().cast(),
            policy: bytes(&policy),
            create: Some(create),
        };
        let owner = Arc::new(Launch {
            table,
            _policy: policy,
            _create: launch,
        });
        // SAFETY: The owner pins both context and policy alongside the table.
        // The caller guarantees the trusted application contract.
        unsafe {
            self.bind_native(
                "application.launch",
                "win32.launch",
                ptr::from_ref(&owner.table).cast(),
                size_of::<streaming_application_launch>(),
                owner,
            )
        }
    }
}
