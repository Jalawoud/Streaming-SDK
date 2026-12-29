//! Named native resource pins belong to an endpoint. Borrowed views and
//! reverse calls belong to one synchronous callback, including on workers.
use crate::common::{Error, Result};
use crate::{Bytes, Handle, Lifetime, Writer, finish, guarded};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    ffi::c_void,
    num::NonZeroUsize,
    ptr,
    rc::Rc,
    sync::Arc,
};

#[repr(C)]
pub struct Binding {
    version: u32,
    size: u32,
    kind: Bytes,
    address: *const c_void,
    len: usize,
    context: *mut c_void,
    retain: Option<Lifetime>,
    release: Option<Lifetime>,
}

#[repr(C)]
pub struct Borrow {
    address: *const c_void,
    len: usize,
}

struct Foreign {
    _reservations: Vec<crate::retirement::Reservation>,
    context: *mut c_void,
    release: Lifetime,
}
// SAFETY: the owner must explicitly support cross-thread use and release.
unsafe impl Send for Foreign {}
unsafe impl Sync for Foreign {}
impl Drop for Foreign {
    fn drop(&mut self) {
        let _scope = suspend();
        unsafe { (self.release)(self.context) };
    }
}

#[derive(Clone)]
pub(crate) struct Resource(Arc<Pinned>);
struct Pinned {
    kind: String,
    // Native domains read the pinned pointer. A bridge-only build still owns the lease.
    #[cfg_attr(
        not(any(
            feature = "host-api",
            feature = "client-modules",
            feature = "client-managers",
            feature = "client"
        )),
        allow(dead_code)
    )]
    address: NonZeroUsize,
    len: usize,
    _owner: Box<dyn Send + Sync>,
}
impl Resource {
    #[cfg(any(
        feature = "host-api",
        feature = "client-modules",
        feature = "client-managers",
        feature = "client"
    ))]
    pub fn address(&self) -> NonZeroUsize {
        self.0.address
    }
    pub fn len(&self) -> usize {
        self.0.len
    }
    pub fn kind(&self) -> &str {
        &self.0.kind
    }
}

fn validate(s: &str) -> Result<()> {
    if s.is_empty()
        || s.len() > 128
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'/'))
    {
        return Err(Error::invalid("invalid resource name or kind"));
    }
    Ok(())
}
unsafe fn label(b: &Bytes) -> Result<&str> {
    let s = std::str::from_utf8(unsafe { b.read() }?).map_err(Error::invalid)?;
    validate(s)?;
    Ok(s)
}
unsafe fn pin(binding: *const Binding, runtimes: &crate::Runtimes) -> Result<Resource> {
    if unsafe { (*binding).version != 1 || ((*binding).size as usize) < size_of::<Binding>() } {
        return Err(Error::invalid("incompatible resource table"));
    }
    let b = unsafe { &*binding };
    let (Some(retain), Some(release)) = (b.retain, b.release) else {
        return Err(Error::invalid("incomplete resource owner"));
    };
    let kind = unsafe { label(&b.kind) }?.to_owned();
    let address = NonZeroUsize::new(b.address.expose_provenance())
        .ok_or_else(|| Error::invalid("null resource"))?;
    if b.len > isize::MAX as usize || address.get().checked_add(b.len).is_none() {
        return Err(Error::invalid("invalid resource length"));
    }
    let len = b.len;
    let context = b.context;
    let reservations = runtimes.reserve()?;
    unsafe { retain(context) };
    Ok(Resource(Arc::new(Pinned {
        kind,
        address,
        len,
        _owner: Box::new(Foreign {
            context,
            release,
            _reservations: reservations,
        }),
    })))
}

pub(crate) type Resources = Rc<RefCell<BTreeMap<String, Resource>>>;
thread_local! {
    static CURRENT: RefCell<Option<Resources>> = const { RefCell::new(None) };
    static CALLBACK: Cell<*const ()> = const { Cell::new(ptr::null()) };
}

pub(crate) fn resource(name: &str, kind: &str) -> Result<Resource> {
    validate(name)?;
    validate(kind)?;
    CURRENT.with_borrow(|slots| {
        slots
            .as_ref()
            .and_then(|m| m.borrow().get(name).cloned())
            .filter(|r| r.kind() == kind)
            .ok_or_else(|| Error::invalid("missing resource or wrong kind"))
    })
}

struct Slots(Option<Resources>);
impl Drop for Slots {
    fn drop(&mut self) {
        drop(CURRENT.replace(self.0.take()));
    }
}
pub(crate) fn using_resources<T>(slots: &Resources, f: impl FnOnce() -> T) -> T {
    let _restore = Slots(CURRENT.replace(Some(slots.clone())));
    f()
}
#[cfg(test)]
pub(crate) fn with_test_resource<T>(
    name: &str,
    kind: &str,
    address: NonZeroUsize,
    len: usize,
    owner: impl Send + Sync + 'static,
    f: impl FnOnce() -> T,
) -> T {
    let slots = CURRENT.with_borrow(|m| m.as_ref().map(|m| m.borrow().clone()).unwrap_or_default());
    let slots = Rc::new(RefCell::new(slots));
    slots.borrow_mut().insert(
        name.to_owned(),
        Resource(Arc::new(Pinned {
            kind: kind.to_owned(),
            address,
            len,
            _owner: Box::new(owner),
        })),
    );
    using_resources(&slots, f)
}

pub(crate) struct View<'a> {
    name: &'a str,
    kind: &'a str,
    address: NonZeroUsize,
    len: usize,
}
impl<'a> View<'a> {
    pub fn new(name: &'a str, kind: &'a str, address: NonZeroUsize, len: usize) -> Self {
        Self {
            name,
            kind,
            address,
            len,
        }
    }
    pub fn bytes(name: &'a str, data: &'a [u8]) -> Self {
        Self::new(
            name,
            "bytes",
            NonZeroUsize::new(data.as_ptr().expose_provenance()).unwrap(),
            data.len(),
        )
    }
}

type Service<'a> = dyn FnMut(&str, &[u8]) -> Result<Vec<u8>> + 'a;
struct Frame<'a> {
    views: &'a [View<'a>],
    service: RefCell<Option<&'a mut Service<'a>>>,
}
pub(crate) struct Scope(*const ());
impl Drop for Scope {
    fn drop(&mut self) {
        CALLBACK.set(self.0);
    }
}
// Each C entry point starts outside its caller's grant scope. In particular,
// constructors run before any endpoint has installed its resource map, and
// destructors may synchronously re-enter the SDK through foreign release hooks.
pub(crate) struct Suspended {
    _callback: Scope,
    _slots: Option<Slots>,
    _services: Option<crate::shared::Restore>,
}
pub(crate) fn suspend() -> Suspended {
    Suspended {
        _callback: Scope(CALLBACK.replace(ptr::null())),
        _slots: CURRENT.try_with(|s| Slots(s.take())).ok(),
        _services: crate::shared::suspend_services(),
    }
}
pub(crate) fn scoped<'a, T>(
    views: &'a [View<'a>],
    service: Option<&'a mut Service<'a>>,
    f: impl FnOnce() -> T,
) -> T {
    let frame = Frame {
        views,
        service: RefCell::new(service),
    };
    let _restore = Scope(CALLBACK.replace(ptr::from_ref(&frame).cast()));
    f()
}
fn callback<T>(f: impl FnOnce(&Frame<'_>) -> Result<T>) -> Result<T> {
    on_frame(CALLBACK.get(), f)
}
fn on_frame<T>(p: *const (), f: impl FnOnce(&Frame<'_>) -> Result<T>) -> Result<T> {
    if p.is_null() {
        return Err(Error::unsupported());
    }
    // SAFETY: scoped() sets this thread's pointer to its stack frame and
    // restores it before the frame drops (also on unwind). No reference to
    // the frame can escape this closure. Nested calls suspend or replace it.
    f(unsafe { &*p.cast::<Frame<'_>>() })
}
pub(crate) fn view(name: &str, kind: &str) -> Result<(NonZeroUsize, usize)> {
    validate(name)?;
    validate(kind)?;
    callback(|frame| {
        frame
            .views
            .iter()
            .find(|v| v.name == name && v.kind == kind)
            .map(|v| (v.address, v.len))
            .ok_or_else(Error::unsupported)
    })
}
pub(crate) fn service(method: &str, input: &[u8]) -> Result<Vec<u8>> {
    call_service(CALLBACK.get(), method, input)
}
fn call_service(frame: *const (), method: &str, input: &[u8]) -> Result<Vec<u8>> {
    on_frame(frame, |frame| {
        let mut s = frame.service.try_borrow_mut().map_err(|_| Error {
            code: 4,
            message: "service already active".into(),
        })?;
        s.as_mut().ok_or_else(Error::unsupported)?(method, input)
    })
}

/// Only use this adapter when wrapping an existing provider handler with
/// its own interface grants. Preserve that handler's synchronous worker
/// services, without disclosing any other callback or its borrowed views.
#[cfg(all(feature = "host-managers", any(target_os = "linux", windows)))]
pub(crate) fn bound<T>(
    mut serve: impl FnMut(&str, &[u8]) -> Result<Vec<u8>>,
    f: impl FnOnce() -> T,
) -> T {
    let outer = CALLBACK.get();
    scoped(
        &[],
        Some(&mut |name: &str, data: &[u8]| {
            if name.starts_with("worker.") {
                call_service(outer, name, data)
            } else {
                serve(name, data)
            }
        }),
        f,
    )
}

/// # Safety
/// The handle is live on this thread. Spans, writer and optional resource
/// table obey streaming_resources.h, including kind and lifetime guarantees.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn streaming_bind_v1(
    handle: *mut Handle,
    name: Bytes,
    binding: *const Binding,
    write: Option<Writer>,
    ctx: *mut c_void,
) -> i32 {
    let _scope = suspend();
    let (Some(write), Some(h)) = (write, unsafe { Handle::local(handle) }) else {
        return 1;
    };
    let Ok(_busy) = h.endpoint.try_borrow_mut() else {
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
            let name = unsafe { label(&name) }?.to_owned();
            let old = if binding.is_null() {
                h.resources.borrow_mut().remove(&name)
            } else {
                let value = unsafe { pin(binding, &h.runtimes) }?;
                h.resources.borrow_mut().insert(name, value)
            };
            drop(old);
            Ok(())
        }),
        write,
        ctx,
    )
}

/// # Safety
/// Spans and output are valid for this call. The caller must end any use
/// of the returned view before returning from the current peer callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn streaming_view_v1(name: Bytes, kind: Bytes, out: *mut Borrow) -> i32 {
    if out.is_null() {
        return 1;
    }
    unsafe {
        out.write(Borrow {
            address: ptr::null(),
            len: 0,
        })
    };
    guarded(|| {
        let (address, len) = view(unsafe { label(&name) }?, unsafe { label(&kind) }?)?;
        unsafe {
            out.write(Borrow {
                address: ptr::with_exposed_provenance(address.get()),
                len,
            })
        };
        Ok(())
    })
    .err()
    .map_or(0, |e| e.code)
}

/// # Safety
/// The caller lends both spans and a synchronous, non-unwinding writer
/// through the call under the rules in streaming_resources.h.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn streaming_service_v1(
    method: Bytes,
    input: Bytes,
    write: Option<Writer>,
    ctx: *mut c_void,
) -> i32 {
    let Some(write) = write else { return 1 };
    let result = guarded(|| {
        let name = std::str::from_utf8(unsafe { method.read() }?).map_err(Error::invalid)?;
        let output = service(name, unsafe { input.read() }?)?;
        let _scope = suspend();
        unsafe { write(ctx, output.as_slice().into()) };
        Ok(())
    });
    let _scope = suspend();
    finish(result, write, ctx)
}

#[cfg(all(windows, feature = "host-api"))]
pub(crate) struct WeakResource(std::sync::Weak<Pinned>);
#[cfg(all(windows, feature = "host-api"))]
impl Resource {
    pub fn identity(&self) -> WeakResource {
        WeakResource(Arc::downgrade(&self.0))
    }
}
#[cfg(all(windows, feature = "host-api"))]
impl WeakResource {
    pub fn matches(&self, other: &Resource) -> bool {
        self.0.ptr_eq(&Arc::downgrade(&other.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::{Shared, shared, with_shared};

    #[test]
    fn nested_entry_hides_and_restores_all_ambient_state_even_on_unwind() {
        let name = "id";
        with_shared(&[Shared::new(7_u32)], || {
            with_test_resource(name, "bytes", NonZeroUsize::MIN, 0, (), || {
                let views = [View::bytes(name, b"abcd")];
                let mut serve = |_: &str, _: &[u8]| {
                    assert_eq!(service("recursive", b"").unwrap_err().code, 4);
                    Ok(vec![9])
                };
                scoped(&views, Some(&mut serve), || {
                    let panic = crate::guarded(|| {
                        let _mask = suspend();
                        assert!(resource(name, "bytes").is_err());
                        assert!(view(name, "bytes").is_err());
                        assert!(service("test", b"").is_err());
                        assert!(shared::<u32>().is_none());
                        panic!("nested provider panic");
                    });
                    assert_eq!(panic.unwrap_err().code, 5);
                    assert_eq!(*shared::<u32>().unwrap(), 7);
                    assert_eq!(resource(name, "bytes").unwrap().len(), 0);
                    assert_eq!(view(name, "bytes").unwrap().1, 4);
                    assert_eq!(service("test", b"").unwrap(), [9]);
                });
                assert!(view(name, "bytes").is_err());
                assert!(service("test", b"").is_err());
            });
            assert!(resource(name, "bytes").is_err());
        });
        assert!(shared::<u32>().is_none());
    }

    #[cfg(all(feature = "host-managers", any(target_os = "linux", windows)))]
    #[test]
    fn bound_router_only_inherits_the_worker_service_for_that_call() {
        let mut outer = |name: &str, _: &[u8]| Ok(name.as_bytes().to_vec());
        let routes = || {
            bound(
                |_, _| Ok(b"local".to_vec()),
                || {
                    assert!(view("secret", "bytes").is_err());
                    assert_eq!(service("extension", b"").unwrap(), b"local");
                    service("worker.cancelled", b"")
                },
            )
        };
        assert!(routes().is_err());
        let views = [View::bytes("secret", b"test")];
        scoped(&views, Some(&mut outer), || {
            assert_eq!(routes().unwrap(), b"worker.cancelled");
            assert_eq!(view("secret", "bytes").unwrap().1, 4);
            assert_eq!(service("extension", b"").unwrap(), b"extension");
        });
        assert!(routes().is_err());
    }
}
