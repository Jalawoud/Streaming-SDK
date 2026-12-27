//! Dynamic entry points shared by native and managed consumers.
//! See include/streaming.h for the caller's lifetime and thread obligations.
#![deny(unsafe_op_in_unsafe_fn)]
mod common;
use common::*;
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
};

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
    context: *mut c_void,
    invoke: Callback,
    release: Lifetime,
}
// SAFETY: streaming_peer explicitly requires concurrency-safe registrations.
unsafe impl Send for Registration {}
unsafe impl Sync for Registration {}
impl Drop for Registration {
    fn drop(&mut self) {
        unsafe { (self.release)(self.context) }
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
unsafe fn register(table: *const Table) -> Result<Option<Peer>> {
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
        context: t.context,
        invoke,
        release,
    };
    Ok(Some(Peer::new(move |m, b| registration.call(m, b))))
}

struct Bridge(Option<Peer>);
impl Endpoint for Bridge {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "echo" => Ok(input.to_vec()),
            "invoke" => self
                .0
                .as_ref()
                .ok_or_else(Error::unsupported)?
                .invoke(method, input),
            "domains" => json(DOMAINS),
            _ => Err(Error::unsupported()),
        }
    }
}
macro_rules! endpoints {
    ($($(#[$attr:meta])* $name:ident),* $(,)?) => {
        $($(#[$attr])* mod $name;)*
        const DOMAINS: &[&str] = &["bridge", $($(#[$attr])* stringify!($name),)*];
        fn open(name: &str, config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
            match name {
                "bridge" => Ok(Box::new(Bridge(peer))),
                $($(#[$attr])* stringify!($name) => $name::open(config, peer),)*
                _ => Err(Error::unsupported()),
            }
        }
    };
}
endpoints!(
    admission,
    desktop,
    registry,
    hooks,
    transport,
    reporting,
    session,
    diagnostics,
    updates,
    viewer,
    interfaces,
    application,
    audio,
    capture,
    encoder,
    network,
    protocol,
    security,
    state,
    #[cfg(all(feature = "managers", any(target_os = "linux", windows)))]
    broker,
    #[cfg(feature = "managers")]
    extensions,
    #[cfg(feature = "managers")]
    native,
    #[cfg(feature = "managers")]
    negotiation,
    #[cfg(feature = "managers")]
    packages,
    #[cfg(feature = "managers")]
    repository,
    #[cfg(feature = "managers")]
    managers,
    #[cfg(feature = "managers")]
    logs,
    #[cfg(feature = "client")]
    client
);

pub struct Handle {
    poisoned: Cell<bool>,
    endpoint: RefCell<Option<Box<dyn Endpoint>>>,
}
fn guarded(f: impl FnOnce() -> Result<()>) -> Result<()> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| {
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
    if out.is_null() {
        return 1;
    }
    unsafe { out.write(ptr::null_mut()) };
    let Some(write) = write else { return 1 };
    finish(
        guarded(|| {
            let name = std::str::from_utf8(unsafe { domain.read() }?).map_err(Error::invalid)?;
            let cfg = unsafe { config.read() }?;
            let endpoint = open(name, if cfg.is_empty() { b"{}" } else { cfg }, unsafe {
                register(peer)
            }?)?;
            let handle = Box::new(Handle {
                poisoned: Cell::new(false),
                endpoint: RefCell::new(Some(endpoint)),
            });
            unsafe { out.write(Box::into_raw(handle)) };
            Ok(())
        }),
        write,
        ctx,
    )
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
    let Some(write) = write else { return 1 };
    let Some(h) = (unsafe { handle.as_ref() }) else {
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
        let output = endpoint.call(name, bytes);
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
    let Some(h) = (unsafe { handle.as_ref() }) else {
        return 1;
    };
    let Ok(mut slot) = h.endpoint.try_borrow_mut() else {
        return 4;
    };
    let result = guarded(|| {
        drop(slot.take());
        Ok(())
    });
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
