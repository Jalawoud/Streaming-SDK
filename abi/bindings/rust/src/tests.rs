use super::*;
use std::cell::RefCell;
use std::sync::Arc;

thread_local! {
    static OWNER: RefCell<Option<Endpoint>> = const { RefCell::new(None) };
}

#[test]
fn busy_close_preserves_the_handle_until_retry() {
    let token = Arc::new(());
    let released = Arc::downgrade(&token);
    let mut endpoint = Endpoint::open_with("bridge", b"", move |method, input| {
        let _live = &token;
        assert_eq!(method, "invoke");
        OWNER.with_borrow_mut(|slot| {
            let error = slot.as_mut().unwrap().close().unwrap_err();
            assert_eq!(error.code, STREAMING_BUSY as i32);
        });
        Ok(input.to_vec())
    })
    .unwrap();

    let handle = endpoint.handle().unwrap();
    assert!(OWNER.replace(Some(endpoint)).is_none());
    let mut output: Option<Vec<u8>> = None;
    // SAFETY: The endpoint remains live on its opening thread. No Rust borrow of the
    // owner is held during the callback. Input, output and writer outlive this call.
    // Like the C conformance test, the callback attempts close during an active call.
    let status = unsafe {
        streaming_call_v1(
            handle.as_ptr(),
            bytes(b"invoke"),
            bytes(b"busy"),
            Some(collect),
            ptr::from_mut(&mut output).cast(),
        )
    };
    assert_eq!(status, STREAMING_OK as i32);
    assert_eq!(output.unwrap(), b"busy");
    let mut endpoint = OWNER.take().unwrap();
    assert_eq!(endpoint.handle().unwrap(), handle);
    assert_eq!(endpoint.call("echo", b"still live").unwrap(), b"still live");
    assert!(released.upgrade().is_some());
    endpoint.close().unwrap();
    assert!(released.upgrade().is_none());
    endpoint.close().unwrap();
    assert_eq!(
        endpoint.call("echo", b"x").unwrap_err().code,
        STREAMING_INVALID as i32
    );
}
