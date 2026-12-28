//! Implementations of the functions in include/streaming_portable.h. Pointer
//! arguments that may be null are checked before dereference. Foreign code
//! retains responsibility for allocations and for honoring callback scope.
use crate::{ffi::*, loader, validate};
use std::ffi::{CStr, c_char, c_void};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

#[unsafe(no_mangle)]
pub extern "C" fn vs_abi_version() -> u32 {
    VS_ABI_VERSION
}

fn message(status: vs_status) -> &'static CStr {
    match status {
        VS_OK => c"Success",
        VS_INVALID => c"Invalid argument",
        VS_INCOMPATIBLE => c"Incompatible plugin ABI",
        VS_UNAVAILABLE => c"Plugin unavailable",
        VS_UNSUPPORTED => c"Operation unsupported",
        VS_FAILED => c"Operation failed",
        VS_CONTRACT => c"Provider response violated the SDK contract",
        VS_BUSY => c"Plugin is busy",
        VS_LIMIT => c"Transfer exceeds the size limit",
        VS_DENIED => c"Operation denied",
        _ => c"Unknown SDK status",
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn vs_status_message(status: vs_status) -> *const c_char {
    message(status).as_ptr()
}

struct Instance {
    plugin: vs_plugin,
    busy: AtomicBool,
}

struct Call<'a>(&'a Instance);

impl Drop for Call<'_> {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::Release);
    }
}

impl Instance {
    fn enter(&self) -> Result<Call<'_>, vs_status> {
        if self.busy.swap(true, Ordering::Acquire) {
            return Err(VS_BUSY);
        }
        Ok(Call(self))
    }
}

const SESSION_SIZE: usize = std::mem::offset_of!(vs_plugin, observe);

fn supported(abi: u32, size: usize) -> bool {
    abi == VS_ABI_VERSION && (size == SESSION_SIZE || size >= size_of::<vs_plugin>())
}

fn capabilities(p: &vs_plugin) -> u32 {
    u32::from(p.prepare.is_some()) * VS_CAP_PREPARE
        + u32::from(p.event.is_some()) * VS_CAP_EVENT
        + u32::from(p.invoke.is_some()) * VS_CAP_INVOKE
        + u32::from(p.observe.is_some()) * VS_CAP_OBSERVE
}

fn install(mut plugin: vs_plugin) -> Result<*mut vs_host, vs_status> {
    if !supported(plugin.abi_version, plugin.struct_size as usize) {
        return Err(VS_INCOMPATIBLE);
    }
    if plugin.struct_size as usize == SESSION_SIZE {
        plugin.observe = None;
    }
    if capabilities(&plugin) == 0 {
        return Err(VS_INVALID);
    }
    let instance = Instance {
        plugin,
        busy: AtomicBool::new(false),
    };
    Ok(Box::into_raw(Box::new(instance)).cast())
}

/// # Safety
/// Pass an initialized table whose functions and context honor the v1 ABI
/// until destruction. `host` must point to writable, disjoint storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vs_attach(plugin: *const vs_plugin, host: *mut *mut vs_host) -> vs_status {
    if host.is_null() {
        return VS_INVALID;
    }
    unsafe { host.write(ptr::null_mut()) };
    if plugin.is_null() {
        return VS_INVALID;
    }
    // Check the prefix before reading any callback of a shorter version.
    // SAFETY: v1 tables begin with two initialized u32s. Copy only the
    // callbacks that exist, leaving the optional tail at its null default.
    let mut table = vs_plugin::default();
    unsafe {
        let size = (*plugin).struct_size as usize;
        if !supported((*plugin).abi_version, size) {
            return VS_INCOMPATIBLE;
        }
        ptr::copy_nonoverlapping(
            plugin.cast::<u8>(),
            ptr::from_mut(&mut table).cast::<u8>(),
            size.min(size_of::<vs_plugin>()),
        );
    }
    match install(table) {
        Ok(instance) => {
            unsafe { host.write(instance) };
            VS_OK
        }
        Err(status) => status,
    }
}

/// # Safety
/// `absolute_path` must point to a terminated UTF-8 path to trusted code,
/// including its dependencies. The library must obey the v1 ABI. `host`
/// must point to a separate writable handle slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vs_open(
    absolute_path: *const c_char,
    host: *mut *mut vs_host,
) -> vs_status {
    unsafe { vs_open_with_rollback(absolute_path, host, ptr::null_mut()) }
}

/// # Safety
/// The requirements of [vs_open] apply. A non-null `rollback` must
/// designate a separate, writable outcome slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vs_open_with_rollback(
    absolute_path: *const c_char,
    host: *mut *mut vs_host,
    rollback: *mut vs_outcome,
) -> vs_status {
    let resolve = || {
        if absolute_path.is_null() {
            return Err(VS_INVALID);
        }
        loader::load(unsafe { CStr::from_ptr(absolute_path) })
    };
    unsafe { create_from(resolve, host, rollback) }
}

/// # Safety
/// A supplied factory must be trusted v1 code. Its context and callbacks must
/// remain valid through destruction. Output slots must be writable and disjoint.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vs_create(
    factory: vs_entry_fn,
    host: *mut *mut vs_host,
    rollback: *mut vs_outcome,
) -> vs_status {
    unsafe { create_from(|| factory.ok_or(VS_INVALID), host, rollback) }
}

unsafe fn create_from(
    resolve: impl FnOnce() -> Result<loader::Entry, vs_status>,
    host: *mut *mut vs_host,
    rollback: *mut vs_outcome,
) -> vs_status {
    if !rollback.is_null() {
        unsafe { rollback.write(vs_outcome::default()) };
    }
    if host.is_null() {
        return VS_INVALID;
    }
    unsafe { host.write(ptr::null_mut()) };
    let entry = match resolve() {
        Ok(entry) => entry,
        Err(status) => return status,
    };
    let mut plugin = vs_plugin::default();
    // SAFETY: the entry takes the actual buffer size and the requested ABI.
    let status = unsafe { entry(VS_ABI_VERSION, size_of::<vs_plugin>(), &mut plugin) };
    if status != VS_OK {
        return if (VS_INVALID..=VS_DENIED).contains(&status) {
            status
        } else {
            VS_CONTRACT
        };
    }
    let result = if plugin.struct_size as usize > size_of::<vs_plugin>() {
        Err(VS_INCOMPATIBLE)
    } else {
        install(plugin)
    };
    match result {
        Ok(instance) => {
            unsafe { host.write(instance) };
            VS_OK
        }
        Err(startup) => {
            // A successful factory transfers one instance even if the
            // host rejects its table. Disposition and cleanup are separate.
            if let Some(destroy) = plugin.destroy {
                let mut cleanup = vs_outcome::default();
                let status = unsafe { destroy(plugin.context, &mut cleanup) };
                settle(&mut cleanup, status);
                if !rollback.is_null() {
                    unsafe { rollback.write(cleanup) };
                }
            }
            startup
        }
    }
}

fn fail(o: &mut vs_outcome, status: vs_status) -> vs_status {
    // Preserve an existing receipt when substituting a contract diagnostic.
    // A plugin-supplied ID is correlation only, never authority.
    let keep_audit = status == VS_CONTRACT && o.has_audit_id == 1;
    *o = vs_outcome {
        action: VS_FAILURE,
        has_audit_id: keep_audit.into(),
        audit_id: if keep_audit { o.audit_id } else { 0 },
        ..Default::default()
    };
    for (dest, &byte) in o.reason.iter_mut().zip(message(status).to_bytes()) {
        *dest = byte as c_char;
    }
    let effect: &[u8] = b"The caller received no usable result for this operation";
    for (dest, &byte) in o.effect.iter_mut().zip(effect) {
        *dest = byte as c_char;
    }
    status
}

fn settle(o: &mut vs_outcome, status: vs_status) -> vs_status {
    if validate::outcome(status, o) {
        status
    } else {
        fail(o, VS_CONTRACT)
    }
}

// Use private storage during dispatch, so a plugin cannot inject unvalidated
// state into a subsequent callback or leave a stale reply on failure.
unsafe fn dispatch(
    host: *mut vs_host,
    outcome: *mut vs_outcome,
    operation: impl FnOnce(&vs_plugin, &mut vs_outcome) -> vs_status,
) -> vs_status {
    if outcome.is_null() {
        return VS_INVALID;
    }
    let mut o = vs_outcome::default();
    // SAFETY: callers keep the handle alive until all dispatches return.
    let status = match unsafe { host.cast::<Instance>().as_ref() } {
        None => fail(&mut o, VS_INVALID),
        Some(instance) => match instance.enter() {
            Ok(_guard) => operation(&instance.plugin, &mut o),
            Err(status) => fail(&mut o, status),
        },
    };
    unsafe { outcome.write(o) };
    status
}

struct ServiceScope<'a> {
    services: &'a vs_services,
    busy: AtomicBool,
}

unsafe extern "C" fn invoke_service(
    context: *mut c_void,
    request: *const vs_request,
    output: *mut u8,
    capacity: usize,
    written: *mut usize,
    outcome: *mut vs_outcome,
) -> vs_status {
    if !written.is_null() {
        unsafe { written.write(0) };
    }
    if outcome.is_null() {
        return VS_INVALID;
    }
    let mut o = vs_outcome::default();
    // SAFETY: with_services passes the scope as the callback context and
    // restricts its lifetime to this synchronous call.
    let status = match unsafe { context.cast::<ServiceScope<'_>>().as_ref() } {
        None => fail(&mut o, VS_INVALID),
        Some(scope) if scope.busy.swap(true, Ordering::Acquire) => fail(&mut o, VS_BUSY),
        Some(scope) => {
            let svc = scope.services;
            let status = unsafe {
                invoke(
                    svc.invoke,
                    svc.context,
                    request,
                    output,
                    capacity,
                    written,
                    &mut o,
                )
            };
            scope.busy.store(false, Ordering::Release);
            status
        }
    };
    unsafe { outcome.write(o) };
    status
}

unsafe fn with_services(
    services: *const vs_services,
    callback: impl FnOnce(*const vs_services) -> vs_status,
) -> vs_status {
    let Some(services) = (unsafe { services.as_ref() }) else {
        return callback(ptr::null());
    };
    if services.invoke.is_none() {
        return callback(ptr::null());
    }
    let scope = ServiceScope {
        services,
        busy: AtomicBool::new(false),
    };
    callback(&vs_services {
        context: ptr::from_ref(&scope).cast_mut().cast(),
        invoke: Some(invoke_service),
    })
}

/// # Safety
/// `host` must stay live throughout the call. Input structures must be
/// initialized, service callbacks must follow the v1 contract and outputs
/// must be writable and disjoint from all other arguments.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vs_prepare(
    host: *mut vs_host,
    services: *const vs_services,
    stream: *const vs_stream,
    plan: *mut vs_plan,
    outcome: *mut vs_outcome,
) -> vs_status {
    if !plan.is_null() {
        unsafe { plan.write(vs_plan::default()) };
    }
    // SAFETY: dispatch holds the instance guard while calling the selected
    // entry point. Services and temporary result buffers cannot be retained.
    unsafe {
        dispatch(host, outcome, |plugin, o| {
            if plan.is_null() || !stream.as_ref().is_some_and(validate::stream) {
                return fail(o, VS_INVALID);
            }
            let Some(prepare) = plugin.prepare else {
                return fail(o, VS_UNSUPPORTED);
            };
            let mut reply = vs_plan::default();
            let status = with_services(services, |table| {
                prepare(plugin.context, table, stream, &mut reply, o)
            });
            let status = settle(o, status);
            if status == VS_OK {
                if !validate::plan(&reply) {
                    return fail(o, VS_CONTRACT);
                }
                plan.write(reply);
            }
            status
        })
    }
}

/// # Safety
/// Same lifetime, alignment and output requirements as [vs_prepare].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vs_event(
    host: *mut vs_host,
    services: *const vs_services,
    stream: *const vs_stream,
    phase: u32,
    outcome: *mut vs_outcome,
) -> vs_status {
    unsafe {
        dispatch(host, outcome, |plugin, o| {
            if !(VS_PREPARING..=VS_APP_RETIRING).contains(&phase)
                || !stream.as_ref().is_some_and(validate::stream)
            {
                return fail(o, VS_INVALID);
            }
            let Some(event) = plugin.event else {
                return fail(o, VS_UNSUPPORTED);
            };
            let status = with_services(services, |table| {
                event(plugin.context, table, stream, phase, o)
            });
            settle(o, status)
        })
    }
}

unsafe fn valid_id(name: *const c_char) -> bool {
    !name.is_null()
        && unsafe { CStr::from_ptr(name) }
            .to_str()
            .is_ok_and(validate::identifier)
}

unsafe fn invoke(
    callback: vs_invoke_fn,
    context: *mut c_void,
    request: *const vs_request,
    output: *mut u8,
    capacity: usize,
    written: *mut usize,
    o: &mut vs_outcome,
) -> vs_status {
    if written.is_null() {
        return fail(o, VS_INVALID);
    }
    unsafe { written.write(0) };
    let Some(r) = (unsafe { request.as_ref() }) else {
        return fail(o, VS_INVALID);
    };
    if r.size > VS_MAX_BYTES || capacity > VS_MAX_BYTES {
        return fail(o, VS_LIMIT);
    }
    if (output.is_null() && capacity > 0)
        || (r.data.is_null() && r.size > 0)
        || r.major == 0
        || !unsafe { valid_id(r.interface_id) && valid_id(r.operation) }
    {
        return fail(o, VS_INVALID);
    }
    let Some(callback) = callback else {
        return fail(o, VS_UNSUPPORTED);
    };
    // A sentinel distinguishes a deliberate empty reply from a forgotten
    // acknowledgement. On failure the caller must ignore the output bytes.
    let mut count = usize::MAX;
    let status = unsafe { callback(context, request, output, capacity, &mut count, o) };
    let status = settle(o, status);
    if status == VS_OK {
        if count > capacity {
            return fail(o, VS_CONTRACT);
        }
        unsafe { written.write(count) };
    }
    status
}

/// # Safety
/// The live handle, NUL-terminated identifiers and input bytes must remain
/// valid. Output storage must be disjoint and writable for the stated size.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vs_invoke(
    host: *mut vs_host,
    request: *const vs_request,
    output: *mut u8,
    capacity: usize,
    written: *mut usize,
    outcome: *mut vs_outcome,
) -> vs_status {
    if !written.is_null() {
        unsafe { written.write(0) };
    }
    unsafe {
        dispatch(host, outcome, |plugin, o| {
            invoke(
                plugin.invoke,
                plugin.context,
                request,
                output,
                capacity,
                written,
                o,
            )
        })
    }
}

/// # Safety
/// `host` must be live, exclusively owned and never used after close.
/// `outcome` must be writable if supplied. Cleanup consumes the handle
/// even if the provider reports an error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vs_close(host: *mut vs_host, outcome: *mut vs_outcome) -> vs_status {
    let mut o = vs_outcome::default();
    let status = match unsafe { host.cast::<Instance>().as_ref() } {
        None => fail(&mut o, VS_INVALID),
        Some(instance) if instance.busy.swap(true, Ordering::Acquire) => fail(&mut o, VS_BUSY),
        Some(instance) => {
            let p = instance.plugin;
            let status = if let Some(destroy) = p.destroy {
                let status = unsafe { destroy(p.context, &mut o) };
                settle(&mut o, status)
            } else {
                o.action = VS_FULFILLED;
                VS_OK
            };
            // SAFETY: this is the unique consuming operation, matching install.
            drop(unsafe { Box::from_raw(host.cast::<Instance>()) });
            status
        }
    };
    if !outcome.is_null() {
        unsafe { outcome.write(o) };
    }
    status
}

/// # Safety
/// A non-null handle must remain live for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vs_capabilities(host: *const vs_host) -> u32 {
    unsafe { host.cast::<Instance>().as_ref() }.map_or(0, |i| capabilities(&i.plugin))
}

/// # Safety
/// All descriptors, byte ranges and synchronized native resources must be
/// valid, readable and immutable until return. The host must remain live,
/// and the outcome must be writable, disjoint storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vs_observe(
    host: *mut vs_host,
    stream: *const vs_stream,
    media: *const vs_media,
    outcome: *mut vs_outcome,
) -> vs_status {
    unsafe {
        dispatch(host, outcome, |plugin, o| {
            if !stream.as_ref().is_some_and(validate::stream)
                || !media.as_ref().is_some_and(|m| validate::media(m))
            {
                return fail(o, VS_INVALID);
            }
            let Some(observe) = plugin.observe else {
                return fail(o, VS_UNSUPPORTED);
            };
            let status = observe(plugin.context, stream, media, o);
            settle(o, status)
        })
    }
}
