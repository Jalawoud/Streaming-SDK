use super::*;

#[test]
fn cpu_and_packet_views_borrow_the_original_call_and_expire_on_return() {
    let expected = Arc::new(AtomicUsize::new(0));
    let address = expected.clone();
    let peer = Peer::new(move |method, data| {
        if method == "portable.close" {
            return fulfilled(Value::Null);
        }
        assert_eq!(method, "portable.observe");
        let header: Value = parse(data)?;
        assert_eq!(header["stream"], info());
        let meta = &header["media"];
        assert_eq!(meta["timestamp_ns"], 777);
        assert_eq!(meta["sequence"], u64::MAX);
        assert!(service("portable.invoke", &[]).is_err());
        assert!(view("plane0", "d3d11.texture").is_err());
        let expected = address.load(Ordering::SeqCst);
        let (start, size) = view("plane0", "bytes")?;
        assert_eq!(start.get(), expected);
        match meta["kind"].as_str().unwrap() {
            "raw" => {
                assert_eq!(meta["planes"][1]["stride"], 2);
                assert_eq!(meta["format"], ffi::VS_NV12);
                let (uv, len) = view("plane1", "bytes")?;
                assert_eq!((size, uv.get(), len), (4, expected + 4, 2));
            }
            "video" => {
                assert_eq!(size, 6);
                assert_eq!(meta["codec"], ffi::VS_AV1);
                assert_eq!(meta["keyframe"], true);
                assert_eq!(meta["after_invalidation"], false);
            }
            "opus" => assert_eq!(size, 6),
            _ => panic!("unexpected observation"),
        }
        fulfilled(Value::Null)
    });
    let mut endpoint = attached(json!({"observe":["raw","opus","video"]}), peer);
    let mut raw = json!({"kind":"raw","format":ffi::VS_NV12,"width":2,"height":2,
        "planes":[{"stride":2,"size":4},{"stride":2,"size":2}]});
    let send = |media: &mut Value, payload: &[u8]| {
        media["sequence"] = json!(u64::MAX);
        media["timestamp_ns"] = json!(777);
        packet(json!({"stream":info(),"media":media}), payload)
    };
    let body = &[0, 255, 33, 0, 128, 10];
    for mut media in [
        raw.clone(),
        json!({"kind":"opus"}),
        json!({"kind":"video","codec":ffi::VS_AV1,"keyframe":true,"after_invalidation":false}),
    ] {
        let data = send(&mut media, body);
        expected.store(
            split(&data).unwrap().1.as_ptr().expose_provenance(),
            Ordering::SeqCst,
        );
        assert_eq!(
            control(&mut *endpoint, "observe", &data)["action"],
            "fulfilled"
        );
        assert!(view("plane0", "bytes").is_err());
    }
    assert!(
        endpoint
            .call("observe", &send(&mut raw, &body[1..]))
            .is_err()
    );
    raw["planes"][0]["stride"] = json!(0);
    assert_eq!(
        control(&mut *endpoint, "observe", &send(&mut raw, body))["status"],
        ffi::VS_INVALID
    );
}

fn native(surface: Value) -> Vec<u8> {
    json(
        json!({"stream":info(),"media":{"sequence":1,"timestamp_ns":2,"width":2,"height":3,
                                    "surface":surface}}),
    )
    .unwrap()
}

#[test]
fn native_layouts_accept_only_the_registered_kind_and_hide_handles_from_json() {
    // Metadata-only peer. No import, native graphics calls or dereference.
    let peer = Peer::new(|method, data| {
        if method == "portable.close" {
            return fulfilled(Value::Null);
        }
        let header: Value = parse(data)?;
        let meta = &header["media"];
        let (kind, offset) = match meta["storage"].as_str().unwrap() {
            "d3d11" => ("d3d11.texture", 4),
            "cv_pixel_buffer" => ("cv.pixel_buffer", 0),
            "hardware_buffer" => ("android.hardware_buffer", 0),
            _ => panic!("unexpected storage"),
        };
        let (handle, size) = view("plane0", kind)?;
        assert_eq!((handle.get(), size), (12345678, 0));
        assert!(!header.to_string().contains("12345678"));
        assert_eq!(meta["planes"][0]["offset"], offset);
        assert!(view("plane0", "bytes").is_err());
        fulfilled(Value::Null)
    });
    let mut endpoint = attached(json!({"observe":["raw"]}), peer);
    for (storage, kind) in [
        ("d3d11", "d3d11.texture"),
        ("cv_pixel_buffer", "cv.pixel_buffer"),
        ("hardware_buffer", "android.hardware_buffer"),
    ] {
        let mut surface = json!({"storage":storage,"resource":"fixture","format":ffi::VS_BGRA8});
        if storage == "d3d11" {
            surface["subresource"] = json!(4);
        }
        let frame = native(surface.clone());
        let token = NonZeroUsize::new(12345678).unwrap();
        with_test_resource("fixture", "wrong.kind", token, 0, (), || {
            assert!(endpoint.call("observe_native", &frame).is_err());
        });
        with_test_resource("fixture", kind, token, 0, (), || {
            assert_eq!(
                control(&mut *endpoint, "observe_native", &frame)["action"],
                "fulfilled"
            );
            surface["handle"] = json!(12345678);
            assert!(endpoint.call("observe_native", &native(surface)).is_err());
        });
        assert!(view("plane0", kind).is_err());
    }
}

#[cfg(unix)]
#[test]
fn dma_and_acquire_fence_are_duplicated_and_borrowed_in_scope() {
    use std::os::fd::AsRawFd;
    // Exercise descriptor identity and lifetime without importing graphics data.
    let source = tempfile::tempfile().unwrap();
    let fence = tempfile::tempfile().unwrap();
    let fd = |file: &std::fs::File| NonZeroUsize::new(file.as_raw_fd() as usize + 1).unwrap();
    let buffer_id = fd(&source);
    let fence_id = fd(&fence);
    let peer = Peer::new(move |method, data| {
        if method == "portable.close" {
            return fulfilled(Value::Null);
        }
        let header: Value = parse(data)?;
        let meta = &header["media"];
        assert_eq!(meta["modifier"], u64::MAX);
        assert_eq!(meta["planes"][0]["offset"], 7);
        assert_eq!(meta["planes"][0]["acquire_fence"], "fence0");
        let (buffer, _) = view("plane0", "dmabuf.fd")?;
        let (ready, _) = view("fence0", "sync.fd")?;
        assert_ne!(buffer, buffer_id);
        assert_ne!(ready, fence_id);
        assert_ne!(buffer, ready);
        fulfilled(Value::Null)
    });
    let mut endpoint = attached(json!({"observe":["raw"]}), peer);
    let frame = native(json!({"storage":"dmabuf","fourcc":1,"modifier":u64::MAX,
        "planes":[{"resource":"buffer","offset":7,"stride":8,"acquire_fence":"ready"}]}));
    with_test_resource("buffer", "dmabuf.fd", buffer_id, 0, source, || {
        assert!(endpoint.call("observe_native", &frame).is_err());
        with_test_resource("ready", "sync.fd", fence_id, 0, fence, || {
            for _ in 0..2 {
                assert_eq!(
                    control(&mut *endpoint, "observe_native", &frame)["action"],
                    "fulfilled"
                );
                assert!(view("fence0", "sync.fd").is_err());
            }
        });
    });
}
