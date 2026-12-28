//! Explicitly exported, typed services. Their identities and authority
//! originate in a live provider. No wire ID can be exchanged for a service.
use crate::common::Error;
use crate::{Bytes, Handle, Table, Writer, finish, guarded, suspend};
use std::{any::Any, cell::RefCell, ffi::c_void, ptr, sync::Arc};

// The caller can supply a runtime token in addition to a full service list.
// A language binding can append its own shutdown gate to that explicit list.
const MAX_SERVICES: usize = 64;
const MAX_EXPLICIT: usize = MAX_SERVICES + 1;

#[derive(Clone)]
pub struct Shared {
    value: Arc<dyn Any + Send + Sync>,
    repeatable: bool,
}
impl Shared {
    pub(crate) fn new(value: impl Send + Sync + 'static) -> Self {
        Self {
            value: Arc::new(value),
            repeatable: false,
        }
    }
    /// Only explicit collection services may occur more than once.
    /// The receiving domain must check domain-specific uniqueness.
    #[cfg(any(test, feature = "host-console", feature = "client-modules"))]
    pub(crate) fn collection(value: impl Send + Sync + 'static) -> Self {
        Self {
            value: Arc::new(value),
            repeatable: true,
        }
    }
}

thread_local! {
    static SERVICES: RefCell<Vec<Shared>> = const { RefCell::new(Vec::new()) };
}
pub(crate) struct Restore(Vec<Shared>);

pub(crate) fn suspend_services() -> Option<Restore> {
    SERVICES.try_with(|s| Restore(s.take())).ok()
}
impl Drop for Restore {
    fn drop(&mut self) {
        drop(SERVICES.replace(std::mem::take(&mut self.0)));
    }
}
pub(crate) fn with_shared<T>(services: &[Shared], f: impl FnOnce() -> T) -> T {
    let _restore = Restore(SERVICES.replace(services.to_vec()));
    f()
}
#[cfg(any(feature = "host-api", feature = "host-console"))]
pub(crate) fn shared_count() -> usize {
    SERVICES.with_borrow(Vec::len)
}
pub(crate) fn shared<T: Send + Sync + 'static>() -> Option<Arc<T>> {
    SERVICES.with_borrow(|list| {
        list.iter()
            .find_map(|s| s.value.clone().downcast::<T>().ok())
    })
}

pub(crate) fn shared_many<T: Send + Sync + 'static>() -> Vec<Arc<T>> {
    SERVICES.with_borrow(|list| {
        list.iter()
            .filter(|s| s.repeatable)
            .filter_map(|s| s.value.clone().downcast::<T>().ok())
            .collect()
    })
}

/// # Safety
/// The source is idle on its opening thread. The name, out pointer and
/// writer are valid under the contract in streaming_shared.h.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn streaming_share_v1(
    handle: *mut Handle,
    name: Bytes,
    out: *mut *mut Shared,
    write: Option<Writer>,
    ctx: *mut c_void,
) -> i32 {
    let _scope = suspend();
    if out.is_null() {
        return 1;
    }
    unsafe { out.write(ptr::null_mut()) };
    let (Some(write), Some(h)) = (write, unsafe { Handle::local(handle) }) else {
        return 1;
    };
    let Ok(slot) = h.endpoint.try_borrow_mut() else {
        return 4;
    };
    finish(
        guarded(|| {
            if h.poisoned.get() {
                return Err(Error {
                    code: 5,
                    message: "close the endpoint after an SDK panic".into(),
                });
            }
            let name = std::str::from_utf8(unsafe { name.read() }?).map_err(Error::invalid)?;
            let endpoint = slot.as_ref().ok_or_else(Error::unsupported)?;
            h.poisoned.set(true);
            let owner = endpoint.share(name);
            h.poisoned.set(false);
            unsafe { out.write(Box::into_raw(Box::new(owner?))) };
            Ok(())
        }),
        write,
        ctx,
    )
}

/// # Safety
/// Supply a live owner array and borrowed input, peer and output arguments
/// as specified in streaming_shared.h and streaming.h.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn streaming_open_shared_v1(
    domain: Bytes,
    config: Bytes,
    peer: *const Table,
    owners: *const *const Shared,
    count: usize,
    out: *mut *mut Handle,
    write: Option<Writer>,
    ctx: *mut c_void,
) -> i32 {
    let _scope = suspend();
    if out.is_null() {
        return 1;
    }
    unsafe { out.write(ptr::null_mut()) };
    let Some(write) = write else { return 1 };
    finish(
        guarded(|| {
            if count > MAX_EXPLICIT + 1 || (count != 0 && owners.is_null()) {
                return Err(Error::invalid("invalid service array"));
            }
            let mut runtimes = crate::Runtimes::default();
            let mut list = Vec::<Shared>::with_capacity(count);
            for i in 0..count {
                let item = unsafe { (*owners.add(i)).as_ref() }
                    .ok_or_else(|| Error::invalid("null service"))?;
                if let Some(runtime) = item.value.downcast_ref::<crate::retirement::Runtime>() {
                    runtimes.add(runtime)?;
                    continue;
                }
                if i == MAX_EXPLICIT || list.len() == MAX_SERVICES {
                    return Err(Error::invalid("too many services"));
                }
                if list.iter().any(|entry| {
                    !(entry.repeatable && item.repeatable)
                        && entry.value.as_ref().type_id() == item.value.as_ref().type_id()
                }) {
                    return Err(Error::invalid("duplicate service type"));
                }
                list.push(item.clone());
            }
            let name = std::str::from_utf8(unsafe { domain.read() }?).map_err(Error::invalid)?;
            let config = unsafe { config.read() }?;
            let peer = unsafe { crate::register(peer, &runtimes) }?;
            let endpoint = with_shared(&list, || {
                crate::open(name, if config.is_empty() { b"{}" } else { config }, peer)
            })?;
            let handle = Box::new(Handle {
                owner: std::thread::current().id(),
                runtimes,
                resources: Default::default(),
                poisoned: std::cell::Cell::new(false),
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
/// Pass null or release a live service exactly once after all opens finish.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn streaming_release_shared_v1(owner: *mut Shared) {
    let _scope = suspend();
    if !owner.is_null() {
        let _ = guarded(|| {
            unsafe { drop(Box::from_raw(owner)) };
            Ok(())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::retirement::Runtime;

    fn open(services: &[Shared]) -> i32 {
        unsafe extern "C" fn discard(_: *mut c_void, _: Bytes) {}
        let owners: Vec<_> = services.iter().map(ptr::from_ref).collect();
        let mut out = ptr::null_mut();
        // SAFETY: The slice, each service, and all output storage live through open.
        let status = unsafe {
            streaming_open_shared_v1(
                b"bridge".as_slice().into(),
                b"".as_slice().into(),
                ptr::null(),
                owners.as_ptr(),
                owners.len(),
                &mut out,
                Some(discard),
                ptr::null_mut(),
            )
        };
        if status == 0 {
            // SAFETY: Consume the successful open once on its owner thread.
            assert_eq!(unsafe { crate::streaming_close_v1(out) }, 0);
        } else {
            assert!(out.is_null());
        }
        status
    }

    #[test]
    fn language_gate_and_user_gate_preserve_service_capacity() {
        let mut grants: Vec<_> = (0..64).map(Shared::collection).collect();
        assert_eq!(open(&grants), 0);
        grants.push(Shared::collection(64));
        assert_eq!(open(&grants), 1);
        grants.pop();
        grants.push(Shared::new(Runtime::default()));
        assert_eq!(open(&grants), 0);
        grants.push(Shared::new(Runtime::default()));
        assert_eq!(open(&grants), 0);
        grants.swap(0, 65);
        assert_eq!(open(&grants), 1);
        grants.swap(0, 65);
        grants.push(Shared::new(Runtime::default()));
        assert_eq!(open(&grants), 1);
    }
}
