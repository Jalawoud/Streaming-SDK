use std::{ffi::c_void, ptr, sync::Arc, thread};
use streaming_sdk::{Endpoint, Error, catalog, service, sys::*, view_bytes, with_native_view};

#[test]
fn resources_keep_their_owners_and_failed_bind_preserves_previous_value() {
    let mut endpoint = Endpoint::open("bridge", b"").unwrap();
    let data = Arc::new([0u8, 255, 42]);
    let weak = Arc::downgrade(&data);
    // SAFETY: The immutable array resides in the pinned Arc allocation.
    unsafe {
        endpoint
            .bind_native("blob", "bytes", data.as_ptr().cast(), data.len(), data)
            .unwrap();
    }
    assert!(weak.upgrade().is_some());
    assert_eq!(endpoint.call("resource", b"blob").unwrap(), b"3");
    let rejected = Arc::new([1u8]);
    let probe = Arc::downgrade(&rejected);
    // SAFETY: Malformed kind cannot be installed and the byte remains pinned.
    let error = unsafe {
        endpoint.bind_native(
            "blob",
            "invalid kind",
            rejected.as_ptr().cast(),
            1,
            rejected,
        )
    }
    .unwrap_err();
    assert_eq!(error.code, STREAMING_INVALID as i32);
    assert!(probe.upgrade().is_none());
    assert_eq!(endpoint.call("resource", b"blob").unwrap(), b"3");
    endpoint.bind_bytes("blob", &[255, 0]).unwrap();
    assert!(weak.upgrade().is_none());
    assert_eq!(endpoint.call("resource", b"blob").unwrap(), b"2");
    endpoint.unbind("blob").unwrap();
    assert!(endpoint.call("resource", b"blob").is_err());
    endpoint.bind_bytes("blob", &[]).unwrap();
    assert_eq!(endpoint.call("resource", b"blob").unwrap(), b"0");
    let data = Arc::new([17u8]);
    let weak = Arc::downgrade(&data);
    // SAFETY: The immutable array resides in the pinned Arc allocation.
    unsafe {
        endpoint
            .bind_native("blob", "bytes", data.as_ptr().cast(), 1, data)
            .unwrap()
    };
    endpoint.close().unwrap();
    assert!(weak.upgrade().is_none());
    assert!(endpoint.bind_bytes("blob", b"x").is_err());
}

#[test]
fn borrowed_views_and_services_are_scoped_to_the_invocation() {
    let mut endpoint = Endpoint::open_with("bridge", b"", |method, input| {
        let copy = view_bytes("payload")?;
        assert_eq!(copy, input);
        assert!(view_bytes("missing").is_err());
        // SAFETY: No pointer escapes. These checks inspect only the declared length.
        unsafe {
            assert!(with_native_view("payload", "other", |_, _| ()).is_err());
            assert_eq!(
                with_native_view("payload", "bytes", |_, len| len)?,
                input.len()
            );
        }
        assert!(service("unknown", b"").is_err());
        if method == "borrow" {
            assert!(service("echo", b"").is_err());
        } else {
            assert_eq!(method, "scoped");
            assert_eq!(service("echo", &[0, 254])?, [0, 254]);
            thread::spawn(|| {
                assert!(view_bytes("payload").is_err());
                assert!(service("echo", b"").is_err());
            })
            .join()
            .unwrap();
        }
        if input == b"reject" {
            return Err(Error::new(42, "peer error"));
        }
        Ok(copy)
    })
    .unwrap();

    for method in ["borrow", "scoped"] {
        assert_eq!(
            endpoint.call(method, b"reject").unwrap_err(),
            Error::new(42, "peer error")
        );
        assert!(view_bytes("payload").is_err());
        assert!(service("echo", b"").is_err());
        for input in [b"".as_slice(), &[0, 255, 42]] {
            assert_eq!(endpoint.call(method, input).unwrap(), input);
        }
        assert!(view_bytes("payload").is_err());
        assert!(service("echo", b"").is_err());
    }
}

#[test]
fn explicit_runtime_tokens_fit_alongside_a_shared_store() {
    let mut source = Endpoint::open("bridge", b"").unwrap();
    source.call("set", b"at capacity").unwrap();
    let mut services = vec![source.share("store").unwrap()];
    for _ in 0..65 {
        let mut root = Endpoint::open("bridge", b"").unwrap();
        services.push(root.share("runtime").unwrap());
    }
    let handles: Vec<_> = services.iter().collect();
    assert!(Endpoint::open_shared("bridge", b"", &handles).is_err());
    let mut child = Endpoint::open_shared("bridge", b"", &handles[..65]).unwrap();
    assert_eq!(child.call("get", b"").unwrap(), b"at capacity");
}

#[test]
fn sharing_is_explicit_and_survives_endpoint_and_owner_release() {
    let mut source = Endpoint::open("bridge", b"").unwrap();
    source.call("set", &[0, 255]).unwrap();
    assert_eq!(
        source.share("unknown").unwrap_err().code,
        STREAMING_UNSUPPORTED as i32
    );
    let store = source.share(catalog::SHARE_BRIDGE_STORE).unwrap();
    assert!(Endpoint::open_shared("bridge", b"", &[&store, &store]).is_err());
    assert!(Endpoint::open_shared("bridge", b"", &[&store; 65]).is_err());
    let mut independent = Endpoint::open_shared("bridge", b"", &[]).unwrap();
    assert_eq!(independent.call("get", b"").unwrap(), b"");
    let mut receiver = Endpoint::open_shared("bridge", b"", &[&store]).unwrap();
    assert_eq!(receiver.call("get", b"").unwrap(), [0, 255]);
    receiver.call("set", b"from receiver").unwrap();
    assert_eq!(source.call("get", b"").unwrap(), b"from receiver");
    source.close().unwrap();
    assert!(source.share(catalog::SHARE_BRIDGE_STORE).is_err());
    thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let mut reader = Endpoint::open_shared("bridge", b"", &[&store]).unwrap();
                assert_eq!(reader.call("get", b"").unwrap(), b"from receiver");
            });
        }
    });
    thread::spawn(move || {
        let mut endpoint =
            Endpoint::open_shared_with("bridge", b"", &[&store], |_, data| Ok(data.to_vec()))
                .unwrap();
        drop(store);
        assert_eq!(endpoint.call("invoke", &[1, 2]).unwrap(), [1, 2]);
        assert_eq!(endpoint.call("get", b"").unwrap(), b"from receiver");
        endpoint.call("set", b"from worker").unwrap();
    })
    .join()
    .unwrap();
    assert_eq!(receiver.call("get", b"").unwrap(), b"from worker");
    assert_eq!(independent.call("get", b"").unwrap(), b"");
}

#[test]
fn raw_presentation_continuation_refuses_reuse() {
    unsafe extern "C" fn sink(context: *mut c_void) -> i32 {
        // SAFETY: Caller lends one counter to this synchronous callback.
        unsafe { *context.cast::<u32>() += 1 };
        STREAMING_PRESENT_ACCEPTED
    }
    unsafe extern "C" fn hook(
        _: *mut c_void,
        next: streaming_present_next,
        token: *mut c_void,
    ) -> i32 {
        let Some(next) = next else {
            return STREAMING_PRESENT_INVALID;
        };
        // SAFETY: Both invocations occur before the synchronous hook returns.
        if unsafe { next(token) } != STREAMING_PRESENT_ACCEPTED {
            return STREAMING_PRESENT_FAILED;
        }
        unsafe { next(token) }
    }
    let mut count = 0u32;
    // SAFETY: The writer and its counter are valid until dispatch completes.
    let status = unsafe {
        streaming_present_v1(
            Some(hook),
            ptr::null_mut(),
            Some(sink),
            ptr::from_mut(&mut count).cast(),
        )
    };
    assert_eq!(status, STREAMING_PRESENT_USED);
    assert_eq!(count, 1);
}
