use super::{Endpoint, Error, Result, bytes, callback, check, collect, sys::*};
use std::ptr::{self, NonNull};
use std::sync::Arc;

/// An explicitly granted, thread-safe capability. Clones share a single native
/// reference. This service can outlive the source endpoint. Only hand it to
/// recipients authorized to use that service.
#[derive(Clone)]
pub struct Shared(Arc<Handle>);

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared").finish_non_exhaustive()
    }
}

struct Handle {
    raw: NonNull<streaming_shared>,
}

// SAFETY: streaming_shared expressly permits cross-thread opens, concurrent
// borrows and final release on any thread. Arc keeps the reference live until
// no Rust open can still be using it.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: Every successful export transfers one reference to this owner.
        unsafe { streaming_release_shared_v1(self.raw.as_ptr()) };
    }
}

impl Shared {
    /// Take ownership of one C service handle. Clones share its final release.
    ///
    /// # Safety
    /// `raw` must be a live, uniquely owned result of [streaming_share_v1]
    /// or an equivalent embedded provider export from the same SDK instance.
    /// Never pass a borrowed handle, release it separately or adopt it twice.
    pub unsafe fn from_raw(raw: NonNull<streaming_shared>) -> Self {
        Self(Arc::new(Handle { raw }))
    }

    pub(super) fn as_ptr(&self) -> *const streaming_shared {
        self.0.raw.as_ptr()
    }
}

impl Endpoint {
    /// Export a named, opaque capability from this endpoint.
    pub fn share(&mut self, name: &str) -> Result<Shared> {
        let source = self.handle()?;
        let mut out = ptr::null_mut();
        let mut diagnostic: Option<Vec<u8>> = None;
        // SAFETY: Exclusive access on the owner thread. Outputs are borrowed
        // synchronously and the name remains valid for the entire call.
        let code = unsafe {
            streaming_share_v1(
                source.as_ptr(),
                bytes(name.as_bytes()),
                &mut out,
                Some(collect),
                ptr::from_mut(&mut diagnostic).cast(),
            )
        };
        check(code, &mut diagnostic)?;
        let handle = NonNull::new(out)
            .ok_or_else(|| Error::new(STREAMING_FAILED as i32, "missing shared service"))?;
        // SAFETY: The successful export just transferred one owned reference.
        Ok(unsafe { Shared::from_raw(handle) })
    }

    /// Borrow up to 64 ordinary services and up to 65 handles including runtime tokens.
    pub fn open_shared(domain: &str, config: &[u8], services: &[&Shared]) -> Result<Self> {
        Self::start_shared(domain, config, None, services)
    }

    /// Open with explicit services and a fresh peer. No peer is inherited.
    pub fn open_shared_with(
        domain: &str,
        config: &[u8],
        services: &[&Shared],
        peer: impl Fn(&str, &[u8]) -> Result<Vec<u8>> + Send + Sync + 'static,
    ) -> Result<Self> {
        let registration = callback::Registration::new(peer);
        Self::start_shared(domain, config, Some(&registration.0), services)
    }

    fn start_shared(
        domain: &str,
        config: &[u8],
        peer: Option<&streaming_peer>,
        services: &[&Shared],
    ) -> Result<Self> {
        if services.len() > 65 {
            return Err(Error::invalid(
                "at most 65 handles including runtime tokens",
            ));
        }
        let handles: Vec<_> = services.iter().map(|s| s.as_ptr()).collect();
        // SAFETY: Every capability and the optional peer table remain live
        // through the call. The SDK retains the selected services and peer.
        Self::open_result(|out, writer| unsafe {
            streaming_open_shared_v1(
                bytes(domain.as_bytes()),
                bytes(config),
                peer.map_or(ptr::null(), ptr::from_ref),
                handles.as_ptr(),
                handles.len(),
                out,
                Some(collect),
                writer,
            )
        })
    }
}
