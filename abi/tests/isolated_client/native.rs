//! Native registrations stay in this process for their entire lifetimes.
use super::{Endpoint, Result, Value, call, json, parse};
use std::{
    ffi::c_void,
    sync::{Arc, Mutex},
};
use streaming_sdk::with_native_view;

unsafe extern "C" {
    fn fixture_resource(index: u32, len: *mut usize) -> *const c_void;
    fn fixture_pacing() -> i32;
}

pub(super) fn run() -> Result<Value> {
    let observed = Arc::new(Mutex::new(Vec::new()));
    let events = observed.clone();
    let mut api = Endpoint::open_with(
        "native",
        br#"{"id":"org.example.test","version":"1.0.0"}"#,
        move |event, body| {
            let (key, kind) = match event {
                "native.image" => ("image", "draw.opengl.image"),
                "native.api" => ("table", "native.api.table"),
                "native.supported" => ("item", "native.supported.item"),
                _ => panic!("unexpected native event {event}"),
            };
            // SAFETY: The current view belongs to our pinned synthetic table.
            // Check only that it exists. The pointer is never retained.
            unsafe {
                with_native_view(key, kind, |address, length| {
                    assert!(!address.is_null() && length >= 8);
                })?
            };
            events.lock().unwrap().push(parse(body));
            Ok(Vec::new())
        },
    )?;
    for (index, name, kind) in [
        (0, "next", "native.supported"),
        (1, "imports", "native.imports"),
        (2, "frame", "draw.opengl.frame"),
    ] {
        let mut len = 0;
        // SAFETY: fixture.c owns exactly these three static immutable
        // objects and their nested strings and descriptors for process life.
        unsafe {
            let ptr = fixture_resource(index, &mut len);
            assert!(!ptr.is_null());
            api.bind_native(name, kind, ptr, len, Arc::new(()))?;
        }
    }
    assert_eq!(
        call(&mut api, "setting", json!([{"color":42},"color"]))?,
        "42"
    );
    assert_eq!(
        call(&mut api, "setting", json!([{}, "missing"]))?,
        Value::Null
    );
    let next = json!({"resource":"next","borrow":true});
    let imports = json!({"resource":"imports","borrow":true});
    let frame = json!({"resource":"frame","borrow":true});
    let source = "core.video-source.test";
    let mut replies = Vec::new();
    for (method, query, expected) in [
        (
            "supported",
            json!([next, 0]),
            json!({"id":"core.video-draw.test","contract":"video-draw/1","version":"1.0.0"}),
        ),
        (
            "find_api",
            json!([imports, "local", "example", 2, 8]),
            json!({"major":2,"size":8}),
        ),
        (
            "image",
            json!([frame, 2, 0]),
            json!({"id":19,"name":null,"width":4,"height":2,"colour":0,"kind":0,"content":[0.0,0.0,1.0,1.0]}),
        ),
        (
            "find_image",
            json!([frame, 2, 2, source]),
            json!({"id":21,"name":source,"width":2,"height":2,"colour":0,"kind":2,"content":[0.0,0.0,1.0,1.0]}),
        ),
    ] {
        let reply = call(&mut api, method, query)?;
        assert_eq!(reply, expected);
        replies.push(reply);
    }
    assert_eq!(
        call(
            &mut api,
            "find_api",
            json!([imports, "local", "example", 2, 9])
        )?,
        Value::Null
    );
    assert_eq!(call(&mut api, "supported", json!([next, 1]))?, Value::Null);
    assert_eq!(
        call(&mut api, "find_image", json!([frame, 2, 2, "wrong"]))?,
        Value::Null
    );
    assert!(call(&mut api, "image", json!([frame, 1, 0])).is_err());
    assert_eq!(*observed.lock().unwrap(), replies);
    // SAFETY: Never dereference or retain a view outside a callback.
    assert!(unsafe { with_native_view("image", "draw.opengl.image", |_, _| ()) }.is_err());
    // SAFETY: The fixture is single-threaded and uses only static SDK samples.
    let score = unsafe { fixture_pacing() };
    assert_eq!(score, 98);
    Ok(json!({"views":replies,"pacing":score}))
}
