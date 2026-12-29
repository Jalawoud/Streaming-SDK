//! Dynamic entry points shared by native and managed consumers.
//! See include/streaming.h for the caller's lifetime and thread obligations.
#![deny(unsafe_op_in_unsafe_fn)]
mod common;
mod constants;
mod present;
#[cfg(any(feature = "client-managers", feature = "client"))]
mod registration;
mod resources;
mod retirement;
use retirement::{Control, Runtimes};
mod shared;
use common::*;
pub use resources::{streaming_bind_v1, streaming_service_v1, streaming_view_v1};
pub use shared::{streaming_open_shared_v1, streaming_release_shared_v1, streaming_share_v1};
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
};

/// Publish the existing host registry and database as a `managers` service
/// named `manager`. Only transfer this grant to trusted host administrators.
/// Clones see live registrations, including those added after publication.
///
/// Transfer the unique result to a binding or release it exactly once with
/// [streaming_release_shared_v1] from this same runtime.
#[cfg(feature = "host-managers")]
#[must_use = "transfer the owned C capability to a binding or release it"]
pub fn export_host_manager(manager: streaming_host_plugins::Manager) -> std::ptr::NonNull<Shared> {
    Box::into_non_null(Box::new(Shared::new(manager)))
}

/// Publish an existing operator-owned update queue from an embedded Rust host.
/// This is the same opaque capability as `managers` service `queue`. It keeps
/// the original permission database, policy scope and transport alive. No
/// database path, Rust object layout or second authority crosses the C ABI.
///
/// Transfer the unique result to a binding or release it exactly once with
/// [streaming_release_shared_v1] from this same runtime.
#[cfg(feature = "host-managers")]
#[must_use = "transfer the owned C capability to a binding or release it"]
pub fn export_update_queue(
    queue: streaming_host_plugins::queue::PackageUpdates,
) -> std::ptr::NonNull<Shared> {
    Box::into_non_null(Box::new(Shared::new(queue)))
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Bytes {
    data: *const u8,
    len: usize,
}
impl From<&[u8]> for Bytes {
    fn from(b: &[u8]) -> Self {
        Self {
            data: b.as_ptr(),
            len: b.len(),
        }
    }
}
impl Bytes {
    unsafe fn read(&self) -> Result<&[u8]> {
        if self.len == 0 {
            return Ok(&[]);
        }
        if self.data.is_null() || self.len > isize::MAX as usize {
            return Err(Error::invalid("invalid span"));
        }
        // SAFETY: the caller lends readable storage for the call.
        Ok(unsafe { std::slice::from_raw_parts(self.data, self.len) })
    }
}
type Writer = unsafe extern "C" fn(*mut c_void, Bytes);
type Callback = unsafe extern "C" fn(*mut c_void, Bytes, Bytes, Writer, *mut c_void) -> i32;
type Lifetime = unsafe extern "C" fn(*mut c_void);
#[repr(C)]
pub struct Table {
    version: u32,
    size: u32,
    context: *mut c_void,
    invoke: Option<Callback>,
    retain: Option<Lifetime>,
    release: Option<Lifetime>,
}
struct Registration {
    runtimes: Runtimes,
    tracked: Option<std::sync::Arc<retirement::Retained>>,
    context: *mut c_void,
    invoke: Callback,
    release: Lifetime,
}
// SAFETY: streaming_peer explicitly requires concurrency-safe registrations.
unsafe impl Send for Registration {}
unsafe impl Sync for Registration {}
impl Drop for Registration {
    fn drop(&mut self) {
        let _scope = suspend();
        let Ok(_permit) = self.runtimes.enter() else {
            return;
        };
        if let Some(owner) = &self.tracked {
            owner.finish();
        } else {
            unsafe { (self.release)(self.context) }
        }
    }
}
#[derive(Default)]
struct Reply {
    value: Option<Vec<u8>>,
    invalid: bool,
}
unsafe extern "C" fn collect(ctx: *mut c_void, bytes: Bytes) {
    // SAFETY: synchronous invocation uses this frame's unique Reply pointer.
    let reply = unsafe { &mut *ctx.cast::<Reply>() };
    if reply.value.is_some() {
        reply.invalid = true;
        return;
    }
    match unsafe { bytes.read() } {
        Ok(b) => reply.value = Some(b.to_vec()),
        Err(_) => reply.invalid = true,
    }
}
impl Registration {
    fn call(&self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let _permit = self.runtimes.enter()?;
        let mut reply = Reply::default();
        let status = unsafe {
            (self.invoke)(
                self.context,
                method.as_bytes().into(),
                input.into(),
                collect,
                ptr::from_mut(&mut reply).cast(),
            )
        };
        let value = reply
            .value
            .filter(|_| !reply.invalid)
            .ok_or_else(|| Error::failed("peer must write exactly once"))?;
        if status == 0 {
            Ok(value)
        } else {
            Err(Error {
                code: status,
                message: String::from_utf8_lossy(&value).into_owned(),
            })
        }
    }
}
unsafe fn register(table: *const Table, runtimes: &Runtimes) -> Result<Option<Peer>> {
    let _permit = runtimes.enter()?;
    if table.is_null() {
        return Ok(None);
    }
    // Read just the fixed prefix before borrowing the whole v1 table.
    if unsafe { (*table).version != 1 || ((*table).size as usize) < size_of::<Table>() } {
        return Err(Error::invalid("incompatible peer table"));
    }
    let t = unsafe { &*table };
    let (Some(invoke), Some(retain), Some(release)) = (t.invoke, t.retain, t.release) else {
        return Err(Error::invalid("incomplete peer"));
    };
    unsafe { retain(t.context) };
    let registration = Registration {
        runtimes: runtimes.clone(),
        tracked: runtimes.track(t.context, release),
        context: t.context,
        invoke,
        release,
    };
    Ok(Some(Peer::new(move |m, b| registration.call(m, b))))
}

#[derive(Clone, Default)]
struct Store(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
struct Bridge(Option<Peer>, Store, Control);
impl Endpoint for Bridge {
    fn share(&self, name: &str) -> Result<Shared> {
        match name {
            "store" => Ok(Shared::new(self.1.clone())),
            "runtime" => Ok(Shared::new(self.2.0.clone())),
            "runtime_control" => Ok(Shared::new(self.2.clone())),
            _ => Err(Error::unsupported()),
        }
    }
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "runtime.retire" => {
                if !input.is_empty() {
                    return Err(Error::invalid("expected empty input"));
                }
                self.2.retire()?;
                Ok(Vec::new())
            }
            "echo" => Ok(input.to_vec()),
            "set" => {
                *self.1.0.lock().map_err(Error::failed)? = input.to_vec();
                Ok(Vec::new())
            }
            "get" => Ok(self.1.0.lock().map_err(Error::failed)?.clone()),
            "invoke" => self
                .0
                .as_ref()
                .ok_or_else(Error::unsupported)?
                .invoke(method, input),
            "domains" => json(DOMAINS),
            "constants" => constants::read(input),
            "catalog" => contract(std::str::from_utf8(input).map_err(Error::invalid)?)
                .map(|s| s.as_bytes().to_vec())
                .ok_or_else(Error::unsupported),
            "resource" => {
                let name = std::str::from_utf8(input).map_err(Error::invalid)?;
                json(resource(name, "bytes")?.len())
            }
            "borrow" => self
                .0
                .as_ref()
                .ok_or_else(Error::unsupported)?
                .invoke_borrowed(method, input, &[View::bytes("payload", input)]),
            "scoped" => self.0.as_ref().ok_or_else(Error::unsupported)?.invoke_with(
                method,
                input,
                &[View::bytes("payload", input)],
                |method, bytes| match method {
                    "echo" => Ok(bytes.to_vec()),
                    _ => Err(Error::unsupported()),
                },
            ),
            _ => Err(Error::unsupported()),
        }
    }
}
macro_rules! contract_table {
    (logs) => {
        include_str!(concat!(env!("OUT_DIR"), "/logs.tsv"))
    };
    (client) => {
        include_str!(concat!(env!("OUT_DIR"), "/client.tsv"))
    };
    (codecs) => {
        include_str!(concat!(env!("OUT_DIR"), "/codecs.tsv"))
    };
    (devices) => {
        include_str!(concat!(env!("OUT_DIR"), "/devices.tsv"))
    };
    (display) => {
        include_str!(concat!(env!("OUT_DIR"), "/display.tsv"))
    };
    (output) => {
        include_str!(concat!(env!("OUT_DIR"), "/output.tsv"))
    };
    (keymap) => {
        include_str!(concat!(env!("OUT_DIR"), "/keymap.tsv"))
    };
    (libraries) => {
        include_str!(concat!(env!("OUT_DIR"), "/libraries.tsv"))
    };
    (managers) => {
        include_str!(concat!(env!("OUT_DIR"), "/managers.tsv"))
    };
    ($name:ident) => {
        include_str!(concat!("../contracts/", stringify!($name), ".tsv"))
    };
}
// Keep the native endpoint and its provider dependencies out of the
// supplied-value build. The full endpoint uses the same conversion code.
macro_rules! endpoint_module {
    (logs) => {
        #[cfg_attr(not(feature = "host-managers"), path = "logs/values.rs")]
        mod logs;
    };
    (client) => {
        #[cfg_attr(not(feature = "client"), path = "client/values.rs")]
        mod client;
    };
    (codecs) => {
        #[cfg_attr(not(feature = "host-modules"), path = "codecs/values.rs")]
        mod codecs;
    };
    (devices) => {
        #[cfg_attr(not(feature = "host-modules"), path = "devices/values.rs")]
        mod devices;
    };
    (display) => {
        #[cfg_attr(not(feature = "host-modules"), path = "display/values.rs")]
        mod display;
    };
    ($name:ident) => {
        mod $name;
    };
}
macro_rules! endpoints {
    ($($(#[$attr:meta])* $name:ident),* $(,)?) => {
        $($(#[$attr])* endpoint_module!($name);)*
        const DOMAINS: &[&str] = &["bridge", $($(#[$attr])* stringify!($name),)*];
        fn contract(name: &str) -> Option<&'static str> {
            match name {
                "bridge" => Some(include_str!("../contracts/bridge.tsv")),
                $($(#[$attr])* stringify!($name) => Some(contract_table!($name)),)*
                _ => None,
            }
        }
        fn open(name: &str, config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
            match name {
                "bridge" => Ok(Box::new(Bridge(
                    peer,
                    shared::<Store>().as_deref().cloned().unwrap_or_default(),
                    shared::<Control>().as_deref().cloned().unwrap_or_default(),
                ))),
                $($(#[$attr])* stringify!($name) => $name::open(config, peer),)*
                _ => Err(Error::unsupported()),
            }
        }
    };
}
endpoints!(
    #[cfg(any(feature = "client-modules", feature = "host-protocol-values"))]
    keymap,
    #[cfg(any(feature = "client-modules", feature = "host-modules"))]
    usbip,
    #[cfg(all(feature = "host-api", feature = "host-values"))]
    output,
    #[cfg(feature = "host-modules")]
    sound,
    #[cfg(feature = "host-modules")]
    clipboard,
    #[cfg(all(feature = "host-api", feature = "host-values"))]
    display,
    #[cfg(all(feature = "host-api", feature = "host-protocol-values"))]
    libraries,
    #[cfg(feature = "host-console")]
    console,
    #[cfg(all(feature = "host-api", feature = "host-values"))]
    codecs,
    #[cfg(feature = "client-modules")]
    players,
    #[cfg(feature = "host-modules")]
    hdr,
    #[cfg(all(feature = "host-api", feature = "host-values"))]
    devices,
    #[cfg(feature = "host-modules")]
    scheduling,
    #[cfg(feature = "host-api")]
    admission,
    #[cfg(feature = "host-api")]
    desktop,
    #[cfg(feature = "host-api")]
    registry,
    #[cfg(feature = "host-api")]
    hooks,
    #[cfg(any(feature = "host-api", feature = "client-api"))]
    cooperative,
    transport,
    #[cfg(feature = "host-api")]
    reporting,
    #[cfg(feature = "host-api")]
    session,
    #[cfg(feature = "host-api")]
    portable,
    #[cfg(feature = "host-api")]
    diagnostics,
    updates,
    #[cfg(feature = "client-api")]
    viewer,
    #[cfg(feature = "host-api")]
    interfaces,
    #[cfg(feature = "host-api")]
    application,
    #[cfg(feature = "host-api")]
    audio,
    #[cfg(feature = "host-api")]
    capture,
    #[cfg(feature = "host-api")]
    encoder,
    #[cfg(feature = "host-api")]
    network,
    #[cfg(feature = "host-api")]
    protocol,
    #[cfg(feature = "host-api")]
    security,
    #[cfg(all(feature = "host-api", any(target_os = "linux", windows)))]
    sandbox,
    #[cfg(feature = "host-api")]
    state,
    #[cfg(all(feature = "host-managers", any(target_os = "linux", windows)))]
    broker,
    #[cfg(feature = "host-managers")]
    extensions,
    #[cfg(feature = "client-managers")]
    native,
    #[cfg(feature = "client-managers")]
    negotiation,
    #[cfg(feature = "host-managers")]
    packages,
    #[cfg(feature = "client-managers")]
    repository,
    #[cfg(any(feature = "host-managers", feature = "client-managers"))]
    managers,
    #[cfg(any(feature = "host-managers", feature = "host-log-values"))]
    logs,
    #[cfg(any(feature = "client", feature = "client-values"))]
    client
);

pub struct Handle {
    owner: std::thread::ThreadId,
    runtimes: Runtimes,
    resources: Resources,
    poisoned: Cell<bool>,
    endpoint: RefCell<Option<Box<dyn Endpoint>>>,
}

impl Handle {
    /// Check the immutable thread ID before borrowing the non-Sync endpoint.
    /// The caller must keep the allocation live for the entire operation.
    unsafe fn local<'a>(handle: *mut Self) -> Option<&'a Self> {
        if handle.is_null() || unsafe { (*handle).owner } != std::thread::current().id() {
            return None;
        }
        // SAFETY: only the opening thread can access the endpoint or its pins.
        Some(unsafe { &*handle })
    }
}

fn guarded(f: impl FnOnce() -> Result<()>) -> Result<()> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|payload| {
        // Contain a second panic from a provider-defined panic payload.
        std::mem::forget(payload);
        Err(Error {
            code: 5,
            message: "SDK panic".into(),
        })
    })
}
fn finish(result: Result<()>, write: Writer, ctx: *mut c_void) -> i32 {
    match result {
        Ok(()) => 0,
        Err(e) => {
            unsafe { write(ctx, e.message.as_bytes().into()) };
            e.code
        }
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn streaming_abi_version() -> u32 {
    1
}

/// # Safety
/// See streaming.h. The caller supplies a writable out pointer, borrowed
/// spans and a valid optional peer table with a readable version/size prefix.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn streaming_open_v1(
    domain: Bytes,
    config: Bytes,
    peer: *const Table,
    out: *mut *mut Handle,
    write: Option<Writer>,
    ctx: *mut c_void,
) -> i32 {
    unsafe { streaming_open_shared_v1(domain, config, peer, ptr::null(), 0, out, write, ctx) }
}

/// # Safety
/// Handle must be live on this thread. Spans and writer must remain valid
/// throughout dispatch. Foreign code may not unwind across the ABI.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn streaming_call_v1(
    handle: *mut Handle,
    method: Bytes,
    input: Bytes,
    write: Option<Writer>,
    ctx: *mut c_void,
) -> i32 {
    let _scope = suspend();
    let Some(write) = write else { return 1 };
    let Some(h) = (unsafe { Handle::local(handle) }) else {
        return 1;
    };
    let Ok(mut slot) = h.endpoint.try_borrow_mut() else {
        return 4;
    };
    if h.poisoned.get() {
        return finish(
            Err(Error {
                code: 5,
                message: "close the endpoint after an SDK panic".into(),
            }),
            write,
            ctx,
        );
    }
    let Some(endpoint) = slot.as_mut() else {
        return 5;
    };
    let result = guarded(|| {
        let name = std::str::from_utf8(unsafe { method.read() }?).map_err(Error::invalid)?;
        let bytes = unsafe { input.read() }?;
        // Only an unwind in the SDK leaves this flag set. A peer may report
        // a panic as an ordinary callback error after containing it itself.
        h.poisoned.set(true);
        let output = using_resources(&h.resources, || endpoint.call(name, bytes));
        h.poisoned.set(false);
        let output = output?;
        unsafe { write(ctx, output.as_slice().into()) };
        Ok(())
    });
    finish(result, write, ctx)
}

/// # Safety
/// Pass a live handle on its opening thread. OK and PANIC consume it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn streaming_close_v1(handle: *mut Handle) -> i32 {
    let _scope = suspend();
    let Some(h) = (unsafe { Handle::local(handle) }) else {
        return 1;
    };
    let Ok(mut slot) = h.endpoint.try_borrow_mut() else {
        return 4;
    };
    let result = guarded(|| {
        drop(slot.take());
        Ok(())
    });
    let pins = std::mem::take(&mut *h.resources.borrow_mut());
    drop(pins);
    drop(slot);
    unsafe { drop(Box::from_raw(handle)) };
    result.err().map_or(0, |e| e.code)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Failing;
    impl Endpoint for Failing {
        fn call(&mut self, _: &str, _: &[u8]) -> Result<Vec<u8>> {
            panic!("provider panic");
        }
    }
    unsafe extern "C" fn record(ctx: *mut c_void, data: Bytes) {
        unsafe { *ctx.cast::<Vec<u8>>() = data.read().unwrap().to_vec() };
    }
    #[test]
    fn panicking_handles_only_allow_cleanup() {
        let handle = Box::into_raw(Box::new(Handle {
            owner: std::thread::current().id(),
            resources: Resources::default(),
            runtimes: Runtimes::default(),
            poisoned: Cell::new(false),
            endpoint: RefCell::new(Some(Box::new(Failing))),
        }));
        let mut output = Vec::<u8>::new();
        for expected in ["SDK panic", "close the endpoint after an SDK panic"] {
            let arg = Bytes::from("call".as_bytes());
            let code = unsafe {
                streaming_call_v1(
                    handle,
                    arg,
                    arg,
                    Some(record),
                    ptr::from_mut(&mut output).cast(),
                )
            };
            assert_eq!(code, 5);
            assert_eq!(output, expected.as_bytes());
        }
        assert_eq!(unsafe { streaming_close_v1(handle) }, 0);
    }
}
