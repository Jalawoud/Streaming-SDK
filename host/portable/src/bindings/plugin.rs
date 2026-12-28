use super::{
    Completion, Error, Media, Phase, Plan, Reply, Request, Services, Status, Stream, media, service,
};
use crate::ffi::*;
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;

/// An instance runs serially, possibly moving between threads. Keep callbacks
/// bounded. All suggestions remain subject to host policy.
pub trait Plugin: Send + 'static {
    /// Set this to true when implementing observe. The host still decides
    /// whether this instance may access a particular stream's media.
    const OBSERVE_MEDIA: bool = false;

    fn observe(&mut self, _stream: &Stream, _media: Media<'_>) -> Reply<()> {
        Err(Error::new(
            Status::Unsupported,
            "This plugin does not observe media",
            "The host continues delivery without observation",
        ))
    }

    fn prepare(&mut self, _stream: &Stream, _services: Services<'_>) -> Reply<Plan> {
        Ok(Completion::fulfilled(Plan::default()))
    }

    fn event(&mut self, _stream: &Stream, _phase: Phase, _services: Services<'_>) -> Reply<()> {
        Ok(Completion::fulfilled(()))
    }

    /// Write into output and return the number of bytes produced.
    fn invoke(&mut self, _request: Request<'_>, _output: &mut [u8]) -> Reply<usize> {
        Err(Error::new(
            Status::Unsupported,
            "This plugin exposes no matching method",
            "The requested operation was not dispatched",
        ))
    }

    /// Called once before drop, including when the owner is dropped implicitly.
    fn close(&mut self) -> Reply<()> {
        Ok(Completion::fulfilled(()))
    }
}

/// Export a v1 native plugin from a Rust `cdylib`. The factory produces a
/// fresh [`Plugin`](crate::bindings::Plugin) for each host instance.
///
/// ```no_run
/// use streaming_portable::{bindings::Plugin, export_plugin};
/// struct Listener;
/// impl Plugin for Listener {}
/// export_plugin!(|| Ok(Listener));
/// ```
#[macro_export]
macro_rules! export_plugin {
    ($factory:expr $(,)?) => {
        /// # Safety
        /// The caller must follow the v1 native plugin contract and provide
        /// writable table storage, then release a successful context exactly once.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn streaming_plugin_v1(
            abi: u32,
            size: usize,
            plugin: *mut $crate::ffi::vs_plugin,
        ) -> $crate::ffi::vs_status {
            let factory = || ($factory)();
            // SAFETY: required by the exported factory's ABI contract.
            unsafe { $crate::bindings::export(abi, size, plugin, factory) }
        }
    };
}

/// # Safety
/// `out` must point to at least `size` writable bytes when the ABI and size match.
#[doc(hidden)]
pub unsafe fn export<P: Plugin>(
    abi: u32,
    size: usize,
    out: *mut vs_plugin,
    factory: impl FnOnce() -> Result<P, Error>,
) -> vs_status {
    let prefix = std::mem::offset_of!(vs_plugin, observe);
    if abi != VS_ABI_VERSION
        || (size < size_of::<vs_plugin>() && (size != prefix || P::OBSERVE_MEDIA))
    {
        return VS_INCOMPATIBLE;
    }
    if out.is_null() {
        return VS_INVALID;
    }
    match guarded(|| factory().map(table)) {
        Ok(mut plugin) => {
            // A session-only v1 host provides no space for the observer
            // slot. Publish precisely the prefix it negotiated.
            let written = size.min(size_of::<vs_plugin>());
            plugin.struct_size = written as u32;
            // SAFETY: the caller supplies that many writable bytes, distinct
            // from the local table. Never form a reference to a short table.
            unsafe {
                ptr::copy_nonoverlapping(ptr::from_ref(&plugin).cast::<u8>(), out.cast(), written)
            };
            VS_OK
        }
        Err(error) => error.status as vs_status,
    }
}

pub(super) fn table<P: Plugin>(instance: P) -> vs_plugin {
    vs_plugin {
        abi_version: VS_ABI_VERSION,
        struct_size: size_of::<vs_plugin>() as u32,
        context: Box::into_raw(Box::new(instance)).cast(),
        prepare: Some(prepare::<P>),
        event: Some(event::<P>),
        invoke: Some(invoke::<P>),
        destroy: Some(destroy::<P>),
        observe: if P::OBSERVE_MEDIA {
            Some(observe::<P>)
        } else {
            None
        },
    }
}

pub(super) fn guarded<T>(call: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    match catch_unwind(AssertUnwindSafe(call)) {
        Ok(reply) => reply,
        Err(payload) => {
            // A custom panic payload can itself panic on drop. Do not
            // unwind across the ABI or include arbitrary text in diagnostics.
            if let Err(second) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
                std::mem::forget(second);
            }
            Err(Error::new(
                Status::Failed,
                "A Rust callback panicked",
                "The operation could not be confirmed",
            ))
        }
    }
}

/// The caller supplies a writable, disjoint outcome slot. Publish output
/// only after the plugin has settled this operation with a valid decision.
pub(super) unsafe fn callback<T>(
    out: *mut vs_outcome,
    run: impl FnOnce() -> Reply<T>,
    commit: impl FnOnce(T) -> Result<(), Error>,
) -> vs_status {
    if out.is_null() {
        return VS_INVALID;
    }
    let reported = guarded(|| {
        let completion = run()?;
        let outcome = completion.outcome.encode()?;
        commit(completion.value).map_err(|mut error| {
            if outcome.has_audit_id != 0 {
                error.diagnostic.audit_id = Some(outcome.audit_id);
            }
            error
        })?;
        Ok(outcome)
    });
    let mut raw = vs_outcome::default();
    let status = match reported {
        Ok(outcome) => {
            raw = outcome;
            VS_OK
        }
        Err(error) => error.encode(&mut raw),
    };
    // SAFETY: required of the caller. Never read uninitialized storage.
    unsafe { out.write(raw) };
    status
}

unsafe extern "C" fn prepare<P: Plugin>(
    context: *mut c_void,
    services: *const vs_services,
    stream: *const vs_stream,
    plan: *mut vs_plan,
    outcome: *mut vs_outcome,
) -> vs_status {
    // SAFETY: table() allocated one P for this context. v1 supplies exclusive
    // access and borrows all remaining objects only until the callback returns.
    unsafe {
        callback(
            outcome,
            || {
                if plan.is_null() {
                    return Err(Error::invalid("Missing plan output"));
                }
                let stream = stream
                    .as_ref()
                    .ok_or_else(|| Error::invalid("Missing stream"))?;
                let plugin = &mut *context.cast::<P>();
                plugin.prepare(&stream.try_into()?, Services(services.as_ref()))
            },
            |value| {
                plan.write(value.try_into()?);
                Ok(())
            },
        )
    }
}

unsafe extern "C" fn event<P: Plugin>(
    context: *mut c_void,
    services: *const vs_services,
    stream: *const vs_stream,
    phase: u32,
    outcome: *mut vs_outcome,
) -> vs_status {
    // SAFETY: same ownership and lifetime as prepare().
    unsafe {
        callback(
            outcome,
            || {
                let stream = stream
                    .as_ref()
                    .ok_or_else(|| Error::invalid("Missing stream"))?;
                let plugin = &mut *context.cast::<P>();
                plugin.event(
                    &stream.try_into()?,
                    phase.try_into()?,
                    Services(services.as_ref()),
                )
            },
            Ok,
        )
    }
}

unsafe extern "C" fn invoke<P: Plugin>(
    context: *mut c_void,
    request: *const vs_request,
    output: *mut u8,
    capacity: usize,
    written: *mut usize,
    outcome: *mut vs_outcome,
) -> vs_status {
    // SAFETY: v1 supplies a live instance, a borrowed request and disjoint
    // output buffers. The callback cannot retain the request or reply.
    unsafe {
        service::receive(
            request,
            output,
            capacity,
            written,
            outcome,
            |request, output| (&mut *context.cast::<P>()).invoke(request, output),
        )
    }
}

unsafe extern "C" fn observe<P: Plugin>(
    context: *mut c_void,
    stream: *const vs_stream,
    media: *const vs_media,
    outcome: *mut vs_outcome,
) -> vs_status {
    // SAFETY: the v1 host keeps the stream and all plane storage live for
    // this call. Only this callback can access this plugin instance.
    unsafe {
        callback(
            outcome,
            || {
                let stream = stream
                    .as_ref()
                    .ok_or_else(|| Error::invalid("Missing stream"))?;
                let stream = Stream::try_from(stream)?;
                let media = media
                    .as_ref()
                    .ok_or_else(|| Error::invalid("Missing media"))?;
                let plugin = &mut *context.cast::<P>();
                media::receive(media, |view| plugin.observe(&stream, view))
            },
            Ok,
        )
    }
}

unsafe extern "C" fn destroy<P: Plugin>(
    context: *mut c_void,
    outcome: *mut vs_outcome,
) -> vs_status {
    // SAFETY: the owner consumes table()'s allocation exactly once. No
    // callback can run concurrently with destruction.
    unsafe {
        callback(
            outcome,
            || {
                let mut instance = Box::from_raw(context.cast::<P>());
                // Separate guards let drop run even if close panicked.
                let closed = guarded(|| instance.close());
                let dropped = guarded(|| {
                    drop(instance);
                    Ok(())
                });
                let result = closed?;
                dropped?;
                Ok(result)
            },
            Ok,
        )
    }
}
