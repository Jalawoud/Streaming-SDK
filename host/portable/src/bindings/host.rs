use super::{
    Capabilities, Completion, Diagnostic, Error, Media, Outcome, Phase, Plan, Plugin, Reply,
    Request, Service, Stream, plugin, service,
};
use crate::ffi::*;
use std::ffi::CString;
use std::mem::ManuallyDrop;
use std::path::Path;
use std::ptr::{self, NonNull};

/// A linked v1 C factory that creates a fresh instance on each successful call.
pub type Factory = unsafe extern "C" fn(u32, usize, *mut vs_plugin) -> vs_status;

/// An operator-approved path to a native v1 implementation.
#[derive(Clone, Copy)]
pub struct TrustedLibrary<'a>(&'a Path);

impl<'a> TrustedLibrary<'a> {
    /// # Safety
    /// The caller must trust the image and all its dependencies, including
    /// constructors and the factory, to obey the v1 ABI and Rust's memory
    /// safety rules. Ensure the approved code cannot be substituted between
    /// authorization and any use of this token. Loading executes code even
    /// before the ABI version is checked.
    pub unsafe fn new(path: &'a Path) -> Self {
        Self(path)
    }
}

/// One trusted instance. All callbacks run synchronously on the calling
/// thread. Hosts with a deadline should keep this handle on a supervised
/// owner thread. Explicit [`Host::close`] reports cleanup diagnostics.
pub struct Host(NonNull<vs_host>);

// SAFETY: v1 instances support moving between calls. Every call takes &mut
// self or consumes the handle, and attached Rust plugins must be Send.
unsafe impl Send for Host {}

impl Host {
    /// Load an administrator-approved, ABI-compatible native library.
    /// Loading runs native code with this process's authority. Only supply
    /// absolute paths from trusted, write-protected deployment settings.
    pub fn load_trusted(library: TrustedLibrary<'_>) -> Result<Self, Error> {
        Self::load_trusted_with(library, |_| {})
    }

    /// Report a rollback warning separately from the original startup
    /// failure. The warning sink cannot turn a rejected factory into a host.
    pub fn load_trusted_with(
        library: TrustedLibrary<'_>,
        on_rollback: impl FnOnce(Diagnostic),
    ) -> Result<Self, Error> {
        let path = library
            .0
            .to_str()
            .and_then(|s| CString::new(s).ok())
            .ok_or_else(|| Error::invalid("Expected a UTF-8 library path without NUL"))?;
        Self::start(
            |host, rollback| {
                // SAFETY: the token attests to the library's contract. The
                // path is terminated and the output slots are disjoint.
                unsafe { vs_open_with_rollback(path.as_ptr(), host, rollback) }
            },
            on_rollback,
        )
    }

    /// Start a linked native plugin. Use [`Host::create_with`] to report
    /// cleanup warnings if startup fails.
    ///
    /// # Safety
    /// The factory and callbacks must honor the v1 ABI, including ownership
    /// transfer, serial calls across threads, and no unwinding across C.
    /// Their code and context must remain valid through destruction.
    pub unsafe fn create(factory: Factory) -> Result<Self, Error> {
        // SAFETY: the caller guarantees the factory's contract.
        unsafe { Self::create_with(factory, |_| {}) }
    }

    /// Start a linked native plugin and separately report any warning
    /// from destroying an instance whose callback table was rejected.
    ///
    /// # Safety
    /// The same requirements as [`Host::create`] apply.
    pub unsafe fn create_with(
        factory: Factory,
        on_rollback: impl FnOnce(Diagnostic),
    ) -> Result<Self, Error> {
        Self::start(
            |host, rollback| {
                // SAFETY: the caller guarantees the factory's contract.
                // Both output slots are live, writable and disjoint.
                unsafe { vs_create(Some(factory), host, rollback) }
            },
            on_rollback,
        )
    }

    fn start(
        initialize: impl FnOnce(&mut *mut vs_host, &mut vs_outcome) -> vs_status,
        on_rollback: impl FnOnce(Diagnostic),
    ) -> Result<Self, Error> {
        let mut raw = ptr::null_mut();
        let mut rollback = vs_outcome::default();
        let status = initialize(&mut raw, &mut rollback);
        if !matches!(rollback.action, VS_PENDING | VS_FULFILLED) {
            // The runtime has already validated the action and its fields.
            let diagnostic = Diagnostic::decode(&rollback).unwrap_or_else(|e| e.diagnostic);
            let _ = plugin::guarded(|| {
                on_rollback(diagnostic);
                Ok(())
            });
        }
        Self::opened(status, raw)
    }

    /// Embed a Rust plugin, using the same C dispatch and validation as a
    /// dynamically loaded instance.
    pub fn attach(instance: impl Plugin) -> Result<Self, Error> {
        let plugin = plugin::table(instance);
        // SAFETY: table() creates a valid owned context and callback table.
        let result = unsafe { Self::attach_table(&plugin) };
        if result.is_err() {
            // Ownership never transferred. Roll back without replacing the
            // original attachment error with a cleanup diagnostic.
            if let Some(destroy) = plugin.destroy {
                // SAFETY: this is the only call consuming this live context.
                unsafe { destroy(plugin.context, &mut vs_outcome::default()) };
            }
        }
        result
    }

    /// Attach an initialized native v1 table, preserving absent callbacks.
    /// On success the host owns the context and calls destroy, if supplied.
    /// On failure the caller retains ownership.
    ///
    /// # Safety
    /// The pointer must refer to a readable v1 table or its negotiated
    /// session prefix for this call. Its callbacks and context must obey
    /// the v1 ABI and stay live through destruction on any calling thread.
    /// Transfer the context to only one host and never unwind across C.
    pub unsafe fn attach_table(plugin: *const vs_plugin) -> Result<Self, Error> {
        let mut raw = ptr::null_mut();
        // SAFETY: the caller supplies the table and its ownership contract.
        let status = unsafe { vs_attach(plugin, &mut raw) };
        Self::opened(status, raw)
    }

    fn opened(status: vs_status, raw: *mut vs_host) -> Result<Self, Error> {
        if status != VS_OK {
            return Err(Error::new(
                status.try_into()?,
                "The native plugin could not be initialized",
                "The host has no instance for this plugin",
            ));
        }
        NonNull::new(raw)
            .map(Self)
            .ok_or_else(|| Error::contract("Missing plugin instance"))
    }

    pub fn capabilities(&self) -> Capabilities {
        // SAFETY: the host is live and reading the table never enters a callback.
        Capabilities(unsafe { vs_capabilities(self.0.as_ptr()) })
    }

    /// Expose authorized, read-only media for the duration of this call.
    /// Observer errors never authorize suppressing or changing delivery.
    pub fn observe(&mut self, stream: &Stream, media: Media<'_>) -> Reply<()> {
        media.send(|description| {
            let mut result = vs_outcome::default();
            // SAFETY: send() keeps the descriptors, slices and owners alive
            // through this synchronous call. The handle is uniquely borrowed.
            let status =
                unsafe { vs_observe(self.0.as_ptr(), &stream.into(), description, &mut result) };
            Ok(Completion {
                outcome: Outcome::decode(status, &result)?,
                value: (),
            })
        })
    }

    pub fn prepare(&mut self, stream: &Stream) -> Reply<Plan> {
        self.prepare_inner(stream, None)
    }

    /// Make a host-owned service available for this callback only.
    pub fn prepare_with(&mut self, stream: &Stream, service: &dyn Service) -> Reply<Plan> {
        self.prepare_inner(stream, Some(service))
    }

    fn prepare_inner(&mut self, stream: &Stream, service: Option<&dyn Service>) -> Reply<Plan> {
        let mut plan = vs_plan::default();
        let mut result = vs_outcome::default();
        let status = service::with_table(service, |services| {
            // SAFETY: self uniquely owns a live host. The ABI borrows all
            // other objects for this synchronous operation only.
            unsafe {
                vs_prepare(
                    self.0.as_ptr(),
                    services,
                    &stream.into(),
                    &mut plan,
                    &mut result,
                )
            }
        });
        Ok(Completion {
            outcome: Outcome::decode(status, &result)?,
            value: plan.try_into()?,
        })
    }

    pub fn event(&mut self, stream: &Stream, phase: Phase) -> Reply<()> {
        self.event_inner(stream, phase, None)
    }

    /// Make a host-owned service available for this callback only.
    pub fn event_with(
        &mut self,
        stream: &Stream,
        phase: Phase,
        service: &dyn Service,
    ) -> Reply<()> {
        self.event_inner(stream, phase, Some(service))
    }

    fn event_inner(
        &mut self,
        stream: &Stream,
        phase: Phase,
        service: Option<&dyn Service>,
    ) -> Reply<()> {
        let mut result = vs_outcome::default();
        let status = service::with_table(service, |services| {
            // SAFETY: same lifetime and exclusivity as prepare_inner.
            unsafe {
                vs_event(
                    self.0.as_ptr(),
                    services,
                    &stream.into(),
                    phase as u32,
                    &mut result,
                )
            }
        });
        Ok(Completion {
            outcome: Outcome::decode(status, &result)?,
            value: (),
        })
    }

    /// Invoke a versioned plugin method. Only the returned prefix of output
    /// is a reply. The runtime never retries a call to resize a buffer.
    pub fn invoke(&mut self, request: Request<'_>, output: &mut [u8]) -> Reply<usize> {
        service::send(request, output, |request, data, cap, written, outcome| {
            // SAFETY: send() keeps the request and disjoint buffers live.
            unsafe { vs_invoke(self.0.as_ptr(), request, data, cap, written, outcome) }
        })
    }

    /// Consume this instance even if cleanup fails. Treat any failure as a
    /// cleanup warning, independent of earlier operation results.
    pub fn close(self) -> Reply<()> {
        ManuallyDrop::new(self).retire()
    }

    fn retire(&mut self) -> Reply<()> {
        let mut result = vs_outcome::default();
        // SAFETY: only close() or drop() can reach here, exactly once.
        let status = unsafe { vs_close(self.0.as_ptr(), &mut result) };
        Ok(Completion {
            outcome: Outcome::decode(status, &result)?,
            value: (),
        })
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.retire();
    }
}
