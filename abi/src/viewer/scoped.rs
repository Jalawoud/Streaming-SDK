//! Caller-owned frames and errors stay in the embedding language. The SDK
//! supplies the same one-shot continuation as the native presentation path.
use super::{PresentHook, Submission, with_present_hook};
use std::{
    cell::Cell,
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
};

const ACCEPTED: i32 = 1;
const SKIPPED: i32 = 0;
const INVALID: i32 = -2;
const USED: i32 = -3;
const PANIC: i32 = -4;
type Status = Result<Submission, i32>;
type Next = unsafe extern "C" fn(*mut c_void) -> i32;
type Hook = unsafe extern "C" fn(*mut c_void, Next, *mut c_void) -> i32;

fn decode(value: i32) -> Status {
    match value {
        ACCEPTED => Ok(Submission::Accepted),
        SKIPPED => Ok(Submission::Skipped),
        code if code < 0 => Err(code),
        _ => Err(INVALID),
    }
}

fn guarded(operation: impl FnOnce() -> Status) -> i32 {
    match catch_unwind(AssertUnwindSafe(operation)) {
        Ok(Ok(Submission::Accepted)) => ACCEPTED,
        Ok(Ok(Submission::Skipped)) => SKIPPED,
        Ok(Err(code)) => code,
        Err(payload) => {
            // A custom payload's destructor may panic at the FFI boundary.
            std::mem::forget(payload);
            PANIC
        }
    }
}

unsafe extern "C" fn advance<N: FnOnce(()) -> Status>(token: *mut c_void) -> i32 {
    let _scope = crate::resources::suspend();
    if token.is_null() {
        return INVALID;
    }
    // SAFETY: The hook borrows this exact cell for its synchronous callback.
    // Take the continuation before entry, so even recursive calls observe USED.
    let pending = unsafe { &*token.cast::<Cell<Option<N>>>() };
    guarded(|| pending.take().ok_or(USED)?(()))
}

struct Scoped {
    hook: Hook,
    context: *mut c_void,
}
impl PresentHook<(), i32> for Scoped {
    fn submit(&mut self, (): (), next: impl FnOnce(()) -> Status) -> Status {
        fn invoke<N: FnOnce(()) -> Status>(hook: Hook, context: *mut c_void, next: N) -> Status {
            let pending = Cell::new(Some(next));
            let token = ptr::from_ref(&pending).cast_mut().cast();
            // SAFETY: The C caller keeps the context alive and confines
            // advance and token to the callback on this thread.
            decode(unsafe { hook(context, advance::<N>, token) })
        }
        invoke(self.hook, self.context, next)
    }
}

/// Dispatch one scoped presentation hook on the calling thread.
///
/// # Safety
/// Both callbacks must obey streaming_present.h. Contexts must remain valid
/// until return. The hook may not retain or transfer its continuation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn streaming_present_v1(
    hook: Option<Hook>,
    hook_context: *mut c_void,
    downstream: Option<Next>,
    downstream_context: *mut c_void,
) -> i32 {
    let _scope = crate::resources::suspend();
    let (Some(hook), Some(downstream)) = (hook, downstream) else {
        return INVALID;
    };
    guarded(|| {
        let sink = |()| {
            // SAFETY: The caller lends this callback and context for the call.
            decode(unsafe { downstream(downstream_context) })
        };
        with_present_hook(
            sink,
            Scoped {
                hook,
                context: hook_context,
            },
        )(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[derive(Default)]
    struct Recorder {
        calls: usize,
        callback: Option<Next>,
        token: *mut c_void,
        inner: i32,
        second: i32,
        recursive: i32,
    }
    unsafe extern "C" fn forward(ctx: *mut c_void, next: Next, token: *mut c_void) -> i32 {
        let recorder = ctx.cast::<Recorder>();
        unsafe {
            (*recorder).callback = Some(next);
            (*recorder).token = token;
            let first = next(token);
            (*recorder).inner = first;
            (*recorder).second = next(token);
            (*recorder).callback = None;
            (*recorder).token = null_mut();
        }
        ACCEPTED
    }
    unsafe extern "C" fn sink(ctx: *mut c_void) -> i32 {
        let recorder = unsafe { &mut *ctx.cast::<Recorder>() };
        recorder.calls += 1;
        recorder.recursive = unsafe { recorder.callback.unwrap()(recorder.token) };
        -75
    }
    unsafe extern "C" fn skip(_: *mut c_void, _: Next, _: *mut c_void) -> i32 {
        SKIPPED
    }
    unsafe extern "C" fn malformed(_: *mut c_void, _: Next, _: *mut c_void) -> i32 {
        2
    }

    #[test]
    fn continuation_is_consumed_before_call_and_error_can_be_handled() {
        let mut recorder = Recorder::default();
        let ctx = ptr::from_mut(&mut recorder).cast();
        let invoke = |hook| unsafe { streaming_present_v1(hook, ctx, Some(sink), ctx) };
        assert_eq!(invoke(None), INVALID);
        assert_eq!(invoke(Some(skip)), SKIPPED);
        assert_eq!(invoke(Some(malformed)), INVALID);
        assert_eq!(invoke(Some(forward)), ACCEPTED);
        assert_eq!(recorder.inner, -75);
        assert_eq!(recorder.recursive, USED);
        assert_eq!(recorder.second, USED);
        assert_eq!(recorder.calls, 1);
    }
}
