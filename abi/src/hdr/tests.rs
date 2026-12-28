use super::*;
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::symlink,
    path::Path,
    process::Command,
    sync::{Arc, Mutex},
};

fn request(width: u32, packed: bool) -> Value {
    let mut input = json!({"context":"device", "width":width, "height":16,
        "settings":RtxHdrSettings { enabled:true, ..Default::default() }});
    if packed {
        input["input"] = "in".into();
        input["output"] = "out".into();
    }
    input
}

fn valid_address(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).unwrap()
}

#[test]
fn rejects_unknown_pointers_permissions_and_aliases_before_startup() {
    let peer = Peer::new(|method, _| {
        assert_eq!(method, "hdr.authorize");
        assert_eq!(view("context", "cuda.context")?.0.get(), 7);
        json(false)
    });
    let mut endpoint = open(b"{}", Some(peer)).unwrap();
    let method = "open_in_current_context";
    let plain = request(16, false);
    assert_eq!(
        endpoint
            .call(method, &json(&plain).unwrap())
            .unwrap_err()
            .code,
        1
    );
    assert!(endpoint.call("is_idle", &[]).is_err());
    assert!(endpoint.call("runtime_root", b"{}").is_err());
    with_test_resource("device", "cuda.context", valid_address(7), 0, (), || {
        for (key, value) in [
            ("context", json!(123)),
            ("width", json!(8193)),
            ("path", json!("/tmp")),
            ("pointer", json!(1)),
        ] {
            let mut input = plain.clone();
            input[key] = value;
            assert_eq!(
                endpoint
                    .call(method, &json(input).unwrap())
                    .unwrap_err()
                    .code,
                1
            );
        }
        assert_eq!(
            endpoint
                .call(method, &json(&plain).unwrap())
                .unwrap_err()
                .code,
            2
        );
        let packed = json(request(16, true)).unwrap();
        with_test_resource("in", RGBA, valid_address(4096), 1024, (), || {
            for (address, size, kind) in [
                (4096, 1024, PQ),
                (4100, 1024, PQ),
                (8192, 1023, PQ),
                (8192, 1024, RGBA),
                (8193, 1024, PQ),
            ] {
                with_test_resource("out", kind, valid_address(address), size, (), || {
                    assert_eq!(
                        endpoint
                            .call("open_with_packed_buffers", &packed)
                            .unwrap_err()
                            .code,
                        1
                    );
                });
            }
        });
    });
    assert!(view("context", "cuda.context").is_err());
}

#[derive(Default)]
struct Sink {
    byte: u8,
    missing_reply: bool,
    denied: bool,
    transfers: Vec<String>,
    warnings: Vec<Value>,
}

fn host(sink: Arc<Mutex<Sink>>) -> Peer {
    Peer::new(move |method, data| {
        let mut state = sink.lock().unwrap();
        let meta: Value = parse(data)?;
        match method {
            "hdr.authorize" => {
                assert_eq!(view("context", "cuda.context")?.0.get(), 7);
                if meta["operation"] == "open_with_packed_buffers" {
                    assert!(view("input", RGBA).is_ok() && view("output", PQ).is_ok());
                }
                return json(!state.denied);
            }
            "hdr.diagnostic" => {
                state.warnings.push(meta);
                return Err(Error::failed("dropped diagnostic"));
            }
            _ => {}
        }
        assert_eq!(view("frame", "cuda.frame")?.0.get(), 9);
        let producing = method == "hdr.produce";
        let (address, len) = view("image", if producing { RGBA } else { PQ })?;
        let pitch = meta["pitch"].as_u64().unwrap() as usize;
        assert_eq!(
            len,
            15 * pitch + 4 * meta["width"].as_u64().unwrap() as usize
        );
        assert_eq!(
            view("stream", "cuda.stream").is_ok(),
            method != "hdr.output"
        );
        state.transfers.push(method.to_owned());
        // SAFETY: only the isolated CPU fixture uses this peer, with a live
        // buffer from calloc or our owned Vec. No driver is in this process.
        let byte = std::ptr::with_exposed_provenance_mut::<u8>(address.get());
        if producing {
            unsafe { byte.write(state.byte) };
        } else {
            assert_eq!(unsafe { byte.read() }, state.byte ^ 0xff);
            if state.missing_reply {
                return Ok(Vec::new());
            }
        }
        json(true)
    })
}

fn image<T>(name: &str, kind: &str, owner: Arc<()>, f: impl FnOnce() -> T) -> T {
    let mut data = vec![0u32; 32 * 16];
    let address = valid_address(data.as_mut_ptr().expose_provenance());
    with_test_resource(name, kind, address, data.len() * 4, (data, owner), f)
}

fn start(ep: &mut dyn Endpoint, width: u32, packed: bool, owner: &Arc<()>) -> Value {
    let method = if packed {
        "open_with_packed_buffers"
    } else {
        "open_in_current_context"
    };
    let payload = json(request(width, packed)).unwrap();
    let result = with_test_resource(
        "device",
        "cuda.context",
        valid_address(7),
        0,
        owner.clone(),
        || {
            image("in", RGBA, owner.clone(), || {
                image("out", PQ, owner.clone(), || ep.call(method, &payload))
            })
        },
    )
    .unwrap();
    parse(&result).unwrap()
}

fn frame(ep: &mut dyn Endpoint, method: &str, owner: &Arc<()>) -> Result<Value> {
    let payload = json(json!({"frame":"frame", "settings":request(16,false)["settings"]}))?;
    with_test_resource(
        "frame",
        "cuda.frame",
        valid_address(9),
        0,
        owner.clone(),
        || parse(&ep.call(method, &payload)?),
    )
}

fn exercise() {
    let state = Arc::new(Mutex::new(Sink::default()));
    let owner = Arc::new(());
    let work = Arc::new(());
    let mut endpoint = crate::open("hdr", b"{}", Some(host(state.clone()))).unwrap();
    let ep = &mut *endpoint;
    assert_eq!(
        ep.call("runtime_root", &[]).unwrap(),
        json(runtime_root()).unwrap()
    );
    let failure = start(ep, 28, false, &owner);
    assert_eq!(failure["Err"]["retired"], true);
    assert!(
        failure["Err"]["reason"]
            .as_str()
            .unwrap()
            .contains("initialize")
    );
    assert_eq!(Arc::strong_count(&owner), 1);

    // The packed views are rejected by the fixture. The SDK retries only
    // after settling startup and explains this change even when logging fails.
    let staged = start(ep, 20, true, &owner);
    assert_eq!(staged["Ok"]["packed"], false);
    assert_eq!(staged["Ok"]["staging"], state.lock().unwrap().warnings[0]);
    assert_eq!(staged["Ok"]["staging"]["action"], "Degrade");
    assert_eq!(ep.call("uses_packed_buffers", &[]).unwrap(), b"false");
    assert_eq!(frame(ep, "process", &work).unwrap()["Ok"]["pending"], false);
    assert_eq!(
        state.lock().unwrap().transfers,
        ["hdr.produce", "hdr.output"]
    );
    assert!(view("image", PQ).is_err());
    assert_eq!(ep.call("retire", &[]).unwrap(), br#"{"Ok":null}"#);
    assert_eq!(Arc::strong_count(&owner), 1);

    assert_eq!(start(ep, 16, true, &owner)["Ok"]["packed"], true);
    assert_eq!(Arc::strong_count(&owner), 4);
    state.lock().unwrap().missing_reply = true;
    let missing = frame(ep, "process_with_output", &work).unwrap();
    assert_eq!(missing["Err"]["retired"], true);
    assert!(
        missing["Err"]["reason"]
            .as_str()
            .unwrap()
            .contains("reading")
    );
    state.lock().unwrap().missing_reply = false;
    assert_eq!(
        frame(ep, "process_with_output", &work).unwrap()["Ok"]["pending"],
        false
    );
    assert_eq!(Arc::strong_count(&work), 1);
    assert_eq!(
        frame(ep, "enqueue_with_release", &work).unwrap()["Ok"]["pending"],
        true
    );
    assert_eq!(
        state.lock().unwrap().transfers.last().unwrap(),
        "hdr.release"
    );
    assert_eq!(Arc::strong_count(&work), 2);
    assert!(frame(ep, "process", &work).is_err());
    state.lock().unwrap().denied = true;
    assert!(ep.call("is_idle", &[]).is_err());
    assert!(ep.call("retire", &[]).is_err());
    assert_eq!(Arc::strong_count(&work), 2);
    state.lock().unwrap().denied = false;
    assert_eq!(ep.call("is_idle", &[]).unwrap(), b"true");
    assert_eq!(Arc::strong_count(&work), 1);

    state.lock().unwrap().byte = 127;
    assert_eq!(
        frame(ep, "process", &work).unwrap()["Err"]["retired"],
        false
    );
    assert_eq!(ep.call("is_idle", &[]).unwrap(), b"false");
    assert_eq!(Arc::strong_count(&work), 2);
    assert_eq!(ep.call("is_idle", &[]).unwrap(), b"true");
    assert_eq!(Arc::strong_count(&work), 1);
    drop(endpoint);
    assert_eq!(Arc::strong_count(&owner), 1);

    // A failed wait in explicit retirement consumes the processor. Closing
    // without a current-context confirmation must not run driver calls at all.
    for deny_close in [false, true] {
        let owner = Arc::new(());
        let work = Arc::new(());
        let mut endpoint = open(b"{}", Some(host(state.clone()))).unwrap();
        assert_eq!(
            start(&mut *endpoint, 16, false, &owner)["Ok"]["packed"],
            false
        );
        assert_eq!(
            frame(&mut *endpoint, "enqueue_with_release", &work).unwrap()["Ok"]["pending"],
            true
        );
        let previous = state.lock().unwrap().warnings.len();
        state.lock().unwrap().denied = deny_close;
        if !deny_close {
            let result: Value = parse(&endpoint.call("retire", &[]).unwrap()).unwrap();
            assert_eq!(result["Err"]["retired"], false);
        }
        drop(endpoint);
        state.lock().unwrap().denied = false;
        assert_eq!(state.lock().unwrap().warnings.len(), previous + 1);
        assert_eq!(Arc::strong_count(&owner), 2);
        assert_eq!(Arc::strong_count(&work), 2);
    }

    // Failed startup with no retirement proof must outlive the handle.
    let mut endpoint = open(b"{}", Some(host(state))).unwrap();
    assert_eq!(
        start(&mut *endpoint, 24, true, &owner)["Err"]["retired"],
        false
    );
    assert!(
        endpoint
            .call(
                "open_in_current_context",
                &json(request(16, false)).unwrap()
            )
            .is_err()
    );
    drop(endpoint);
    assert_eq!(Arc::strong_count(&owner), 4);
}

#[test]
fn sdk_effect_callbacks_staging_and_gpu_pin_lifetimes() {
    // A child isolates both the SDK's process-wide runtime cache and loader
    // environment. Never point the test at the installed CUDA runtime.
    const CHILD: &str = "STREAMING_ABI_HDR_FIXTURE";
    if std::env::var_os(CHILD).is_some() {
        assert_eq!(
            std::env::var_os(CHILD),
            std::env::var_os("STREAMING_TRUEHDR_RUNTIME")
        );
        assert_eq!(
            fs::read_link(runtime_root().join("nvvfx/libs/libVideoFX.so")).unwrap(),
            runtime_root().join("libcuda.so.1")
        );
        exercise();
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let binary = root.join("libcuda.so.1");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/hdr/fixture.c");
    assert!(
        Command::new("cc")
            .args(["-std=c11", "-shared", "-fPIC", "-Wall", "-Werror"])
            .arg(source)
            .arg("-o")
            .arg(&binary)
            .status()
            .unwrap()
            .success()
    );
    fs::create_dir_all(root.join("nvvfx/libs")).unwrap();
    fs::create_dir_all(root.join("nvidia_vfx.libs")).unwrap();
    symlink(
        &binary,
        root.join("nvidia_vfx.libs/libcudart-256e6409.so.12.9.79"),
    )
    .unwrap();
    for name in [
        "libnppc.so.12",
        "libnppial.so.12",
        "libnppicc.so.12",
        "libnppidei.so.12",
        "libnppig.so.12",
        "libcudnn.so.9",
        "libNVCVImage.so",
        "libnvngxruntime.so",
        "libVideoFXLocal.so",
        "libVideoFX.so",
        "libnvVFXTrueHDR.so",
        "libnvidia-ngx-truehdr.so.1.2.3",
    ] {
        symlink(&binary, root.join("nvvfx/libs").join(name)).unwrap();
    }
    let test = std::thread::current().name().unwrap().to_string();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &test, "--nocapture"])
        .env(CHILD, &root)
        .env("STREAMING_TRUEHDR_RUNTIME", &root)
        .env("LD_LIBRARY_PATH", &root)
        .output()
        .unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "child stdout {:?}, stderr {:?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
