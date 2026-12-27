//! In-process presentation through streaming_present_v1. Frames can borrow
//! from their caller and may contain non-Send resources owned by this thread.

use crate::sys::*;
use std::{
    cell::Cell,
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    ptr,
};

pub mod timing_feed;
mod timing_types;

#[cfg(test)]
mod tests;

/// Acceptance records a handoff. Display feedback belongs to the presenter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Submission {
    Accepted,
    Skipped,
}

/// A hook owns a frame and can pass it downstream at most once.
///
/// A hook may inspect or replace the returned error or submission status.
///
/// ```compile_fail
/// use streaming_sdk::presentation::{PresentHook, Submission};
/// struct Twice;
/// impl PresentHook<u8, ()> for Twice {
///     fn submit(&mut self, frame: u8, next: impl FnOnce(u8) -> Result<Submission, ()>)
///         -> Result<Submission, ()> {
///         next(frame)?;
///         next(frame)
///     }
/// }
/// ```
///
/// A continuation borrows this submission and cannot be saved for a later frame.
///
/// ```compile_fail
/// use streaming_sdk::presentation::{PresentHook, Submission};
/// struct Saved(Option<Box<dyn FnOnce(u8) -> Result<Submission, ()>>>);
/// impl PresentHook<u8, ()> for Saved {
///     fn submit(&mut self, _: u8, next: impl FnOnce(u8) -> Result<Submission, ()>)
///         -> Result<Submission, ()> {
///         self.0 = Some(Box::new(next));
///         Ok(Submission::Skipped)
///     }
/// }
/// ```
pub trait PresentHook<Frame, Error> {
    fn submit(
        &mut self,
        frame: Frame,
        next: impl FnOnce(Frame) -> Result<Submission, Error>,
    ) -> Result<Submission, Error>;
}

/// Wrap a presenter in a synchronous hook. The outermost hook runs first.
/// The SDK borrows both callbacks for one submission on the calling thread.
pub fn with_present_hook<Frame, Error>(
    mut downstream: impl FnMut(Frame) -> Result<Submission, Error>,
    mut hook: impl PresentHook<Frame, Error>,
) -> impl FnMut(Frame) -> Result<Submission, Error> {
    move |frame| {
        // Only the continuation, opaque callback contexts and integer statuses
        // cross the ABI. Keep the frame and arbitrary Rust errors in local slots.
        let forwarded = Cell::new(None);
        let inner = Reply::default();
        let outer = Reply::default();
        let status = dispatch(
            |next, token| {
                outer.capture(|| {
                    hook.submit(frame, |frame| {
                        forwarded.set(Some(frame));
                        let next = next.expect("missing SDK presentation continuation");
                        // SAFETY: next and its matching token are used once,
                        // before the synchronous hook callback returns.
                        inner.finish(unsafe { next(token) })
                    })
                })
            },
            || inner.capture(|| downstream(forwarded.take().expect("missing forwarded frame"))),
        );
        outer.finish(status)
    }
}

type Outcome<E> = std::thread::Result<Result<Submission, E>>;
struct Reply<E>(Cell<Option<Outcome<E>>>);

impl<E> Default for Reply<E> {
    fn default() -> Self {
        Self(Cell::new(None))
    }
}

impl<E> Reply<E> {
    fn status(outcome: &Outcome<E>) -> i32 {
        match outcome {
            Ok(Ok(Submission::Accepted)) => STREAMING_PRESENT_ACCEPTED,
            Ok(Ok(Submission::Skipped)) => STREAMING_PRESENT_SKIPPED,
            Ok(Err(_)) => STREAMING_PRESENT_FAILED,
            Err(_) => STREAMING_PRESENT_PANIC,
        }
    }

    // Never unwind through C. Restore the original payload after the call so
    // even a hook that catches a downstream panic sees the original behavior.
    fn capture(&self, call: impl FnOnce() -> Result<Submission, E>) -> i32 {
        let outcome = catch_unwind(AssertUnwindSafe(call));
        let status = Self::status(&outcome);
        self.0.set(Some(outcome));
        status
    }

    fn finish(&self, status: i32) -> Result<Submission, E> {
        let outcome = self.0.take().expect("SDK did not invoke the presenter");
        assert_eq!(
            status,
            Self::status(&outcome),
            "unexpected presentation status"
        );
        outcome.unwrap_or_else(|panic| resume_unwind(panic))
    }
}

fn dispatch<H, D>(hook: H, downstream: D) -> i32
where
    H: FnOnce(streaming_present_next, *mut c_void) -> i32,
    D: FnOnce() -> i32,
{
    unsafe extern "C" fn invoke<H>(
        context: *mut c_void,
        next: streaming_present_next,
        token: *mut c_void,
    ) -> i32
    where
        H: FnOnce(streaming_present_next, *mut c_void) -> i32,
    {
        // SAFETY: dispatch lends this exact Option<H> for the synchronous call.
        match unsafe { &mut *context.cast::<Option<H>>() }.take() {
            Some(call) => call(next, token),
            None => STREAMING_PRESENT_USED,
        }
    }

    unsafe extern "C" fn present<D: FnOnce() -> i32>(context: *mut c_void) -> i32 {
        // SAFETY: dispatch lends this exact Option<D> for the synchronous call.
        match unsafe { &mut *context.cast::<Option<D>>() }.take() {
            Some(call) => call(),
            None => STREAMING_PRESENT_USED,
        }
    }

    let mut hook = Some(hook);
    let mut downstream = Some(downstream);
    // SAFETY: The callbacks have separate stack slots, each lives until
    // streaming_present_v1 returns and catches panics from its user code.
    unsafe {
        streaming_present_v1(
            Some(invoke::<H>),
            ptr::from_mut(&mut hook).cast(),
            Some(present::<D>),
            ptr::from_mut(&mut downstream).cast(),
        )
    }
}
