//! Adapt a synchronous, same-thread visitor to the SDK's retained peer table.
//! Domains that dispatch on other threads must use an owned peer instead.

use crate::{Error, Result, sys::STREAMING_BUSY};
use std::{
    marker::PhantomData,
    ptr,
    sync::{
        Arc,
        atomic::{AtomicPtr, Ordering},
    },
    thread,
};

/// An owned proxy accepted by [crate::Endpoint::open_with] and
/// [crate::Endpoint::open_shared_with]. The proxy can outlive the visitor,
/// but it can only invoke the visitor within [with_peer].
pub type Peer = Box<dyn Fn(&str, &[u8]) -> Result<Vec<u8>> + Send + Sync + 'static>;

struct Registration<'a, F> {
    address: Arc<AtomicPtr<()>>,
    _borrow: PhantomData<&'a mut F>,
}

impl<'a, F> Registration<'a, F> {
    fn new(peer: &'a mut F) -> Self {
        Self {
            address: Arc::new(AtomicPtr::new(ptr::from_mut(peer).cast())),
            _borrow: PhantomData,
        }
    }
}

impl<F> Drop for Registration<'_, F> {
    fn drop(&mut self) {
        // Revoke prior to releasing the exclusive borrow, even on unwind.
        self.address.store(ptr::null_mut(), Ordering::Release);
    }
}

/// Lend a local visitor to a synchronous SDK operation.
///
/// The visitor may borrow its caller's state and does not need to implement
/// `Send` or `Sync`. The proxy checks the thread and the active registration
/// on each invocation. Calls from another thread fail with `STREAMING_INVALID`.
/// Reentrant calls and calls after this scope ends fail with `STREAMING_BUSY`.
/// A panic in the visitor also disables the proxy for the rest of the scope.
/// An endpoint may retain the proxy after return but cannot use it to reach
/// the visitor again. For asynchronous providers, use an owned peer instead.
///
/// ```
/// use streaming_sdk::{Endpoint, Result, scoped};
///
/// # fn main() -> Result<()> {
/// let mut observed = Vec::new();
/// let output = scoped::with_peer(
///     |_, bytes| {
///         observed.extend_from_slice(bytes);
///         Ok(bytes.to_vec())
///     },
///     |peer| Endpoint::open_with("bridge", b"", peer)?.call("invoke", b"data"),
/// )?;
/// assert_eq!(observed, b"data");
/// assert_eq!(output, observed);
/// # Ok(())
/// # }
/// ```
pub fn with_peer<F, R>(mut peer: F, call: impl FnOnce(Peer) -> R) -> R
where
    F: FnMut(&str, &[u8]) -> Result<Vec<u8>>,
{
    let registration = Registration::new(&mut peer);
    let address = registration.address.clone();
    let owner = thread::current().id();
    let result = call(Box::new(move |method, input| {
        if thread::current().id() != owner {
            return Err(Error::invalid("scoped callback on a different thread"));
        }
        let raw = address.swap(ptr::null_mut(), Ordering::AcqRel);
        if raw.is_null() {
            return Err(Error::new(
                STREAMING_BUSY as i32,
                "inactive scoped callback",
            ));
        }
        // SAFETY: Registration exclusively borrows the exact F at this
        // address. Only the owner thread can reach here. The slot is empty
        // during the call, which prevents aliasing on reentry. On panic it
        // stays empty, and the guard always revokes it before F can drop.
        let reply = unsafe { (&mut *raw.cast::<F>())(method, input) };
        address.store(raw, Ordering::Release);
        reply
    }));
    drop(registration);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::Cell,
        panic::{AssertUnwindSafe, catch_unwind},
        rc::Rc,
        sync::OnceLock,
    };

    #[test]
    fn scoped_peer_rejects_worker_reentry_and_retained_calls() {
        let slot = OnceLock::<Peer>::new();
        let visits = Rc::new(Cell::new(0));
        let mut payload = Vec::new();
        with_peer(
            |_, data| {
                visits.set(visits.get() + 1);
                payload.extend_from_slice(data);
                let error = slot.get().unwrap()("nested", b"").unwrap_err();
                assert_eq!(error.code, STREAMING_BUSY as i32);
                Ok(data.to_vec())
            },
            |peer| {
                assert!(slot.set(peer).is_ok());
                let invoke = slot.get().unwrap();
                thread::scope(|scope| {
                    scope
                        .spawn(|| assert!(invoke("worker", b"").is_err()))
                        .join()
                        .unwrap();
                });
                assert_eq!(invoke("visit", b"a").unwrap(), b"a");
                assert_eq!(invoke("visit", b"b").unwrap(), b"b");
            },
        );
        assert!(slot.get().unwrap()("late", b"").is_err());
        assert_eq!(visits.get(), 2);
        assert_eq!(payload, b"ab");
    }

    #[test]
    fn late_calls_cannot_reach_a_later_registration() {
        let old = with_peer(|_, _| Ok(b"old".to_vec()), |peer| peer);
        with_peer(
            |_, _| Ok(b"new".to_vec()),
            |current| {
                assert!(old("late", b"").is_err());
                assert_eq!(current("current", b"").unwrap(), b"new");
            },
        );
    }

    #[test]
    fn visitor_and_outer_panics_revoke_the_callback() {
        let retained = with_peer(
            |_, _| panic!("visitor"),
            |peer| {
                assert!(catch_unwind(AssertUnwindSafe(|| peer("panic", b""))).is_err());
                assert!(peer("late", b"").is_err());
                peer
            },
        );
        assert!(retained("late", b"").is_err());
        let mut kept = None;
        let result = catch_unwind(AssertUnwindSafe(|| {
            with_peer(
                |_, _| Ok(Vec::new()),
                |peer| {
                    kept = Some(peer);
                    panic!("endpoint");
                },
            )
        }));
        assert!(result.is_err());
        assert!(kept.unwrap()("late", b"").is_err());
    }
}
