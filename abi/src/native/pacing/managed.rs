//! Callback adapters for applications that cannot register C function pointers.
//! StreamingCaptureClockReader has no context. Policy calls are owner-thread-only and
//! the SDK permits one active stack. Install the peer only for the enclosing
//! call and suspend the route while application code executes.
use super::*;
use std::{
    cell::Cell,
    ffi::{CStr, c_char},
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
};

struct Route {
    peer: Peer,
    clock: bool,
    graph: bool,
    error: Option<Error>,
}
thread_local! {
    static CURRENT: Cell<Option<Route>> = const {Cell::new(None)};
}
struct Restore(Option<Route>);
impl Drop for Restore {
    fn drop(&mut self) {
        CURRENT.set(self.0.take());
    }
}
pub(super) fn run(
    clock: bool,
    graph: bool,
    peer: Option<&Peer>,
    f: impl FnOnce() -> Result<Vec<u8>>,
) -> Result<Vec<u8>> {
    if !clock && !graph {
        return f();
    }
    let route = Route {
        peer: device::peer(peer)?.clone(),
        clock,
        graph,
        error: None,
    };
    let _restore = Restore(CURRENT.replace(Some(route)));
    let result = f();
    if let Some(e) = CURRENT.take().and_then(|route| route.error) {
        return Err(e);
    }
    result
}

fn invoke<T>(clock: bool, f: impl FnOnce(&Peer) -> Result<T>) -> Option<T> {
    let mut route = CURRENT.take()?;
    let enabled = if clock { route.clock } else { route.graph };
    let result = if enabled && route.error.is_none() {
        // No unwinding across a provider's C frame. Preserve the first error
        // until the presenter returns from the original policy call.
        match catch_unwind(AssertUnwindSafe(|| f(&route.peer))) {
            Ok(Ok(value)) => Some(value),
            Ok(Err(e)) => {
                route.error = Some(e);
                None
            }
            Err(_) => {
                route.error = Some(Error::failed("pacing peer panicked"));
                None
            }
        }
    } else {
        None
    };
    CURRENT.set(Some(route));
    result
}

#[repr(C)]
#[derive(Deserialize)]
struct Clock(i64, u64, u64);
type Reader = unsafe extern "C" fn(u64, *mut Clock) -> i32;
unsafe extern "C" fn read(host: u64, out: *mut Clock) -> i32 {
    if out.is_null() || !out.is_aligned() {
        return 0;
    }
    let result = invoke(true, |peer| {
        parse::<Option<Clock>>(&peer.invoke("native.pacing.clock", &json(host)?)?)
    });
    let Some(Some(clock)) = result else { return 0 };
    // SAFETY: the provider supplies a writable StreamingCaptureClock for this call.
    unsafe { out.write(clock) };
    1
}
pub(super) fn set_clock(stack: &mut Stack, enabled: bool) -> Result<Vec<u8>> {
    let policy = stack
        .policy
        .ok_or_else(|| Error::invalid("missing policy"))?;
    let reader: Reader = read;
    let (p, n) = if enabled {
        (ptr::from_ref(&reader).cast(), size_of::<Reader>())
    } else {
        (ptr::null(), 0)
    };
    // SAFETY: the shim copies the function pointer before returning. The
    // executable thunk is static and no application pointer is retained.
    if unsafe { streaming_policy_clock(stack.plugin.table(), policy.as_ptr(), p, n) } == 0 {
        return Err(Error::failed("failed to install capture reader"));
    }
    stack.managed_clock = enabled;
    stack.clock = None;
    json(())
}

#[repr(C)]
struct Canvas {
    ctx: *mut c_void,
    label: unsafe extern "C" fn(*mut c_void, *const c_char, i32, i32, u32),
    line: extern "C" fn(*mut c_void, i32, i32, i32, i32, u32, i32),
}
unsafe extern "C" fn label(_: *mut c_void, text: *const c_char, x: i32, y: i32, color: u32) {
    invoke(false, |peer| {
        if text.is_null() {
            return Err(Error::failed("missing graph label"));
        }
        // SAFETY: the provider lends a terminated label until this call returns.
        let text = unsafe { CStr::from_ptr(text) }
            .to_str()
            .map_err(Error::failed)?;
        peer.invoke("native.pacing.label", &json((text, x, y, color))?)
    });
}
extern "C" fn line(_: *mut c_void, x: i32, y: i32, x2: i32, y2: i32, color: u32, width: i32) {
    invoke(false, |peer| {
        peer.invoke("native.pacing.line", &json((x, y, x2, y2, color, width))?)
    });
}
pub(super) fn graph(stack: &Stack, now: u64) -> Result<Vec<u8>> {
    let policy = stack
        .policy
        .ok_or_else(|| Error::invalid("missing policy"))?;
    let canvas = Canvas {
        ctx: ptr::null_mut(),
        label,
        line,
    };
    // SAFETY: repr(C) StreamingGraphCanvas is lent for one synchronous draw.
    let code = unsafe {
        streaming_policy_canvas(
            stack.plugin.table(),
            policy.as_ptr(),
            now,
            ptr::from_ref(&canvas).cast(),
            size_of::<Canvas>(),
        )
    };
    if code < 0 {
        return Err(Error::failed("graph drawing failed"));
    }
    json(code)
}
