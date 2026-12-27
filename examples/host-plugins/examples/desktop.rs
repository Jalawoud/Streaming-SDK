//! Optional desktop workers for an application that owns its encoder and transport.
//! This example uses generated pixels. No desktop, microphone or network access.
use serde_json::{Value, json};
use standalone_plugin_host::{Error, manager, select_provider, set_enabled};
use std::{
    cell::RefCell,
    fs,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use streaming_sdk::{
    Endpoint, Error as SdkError, Result as SdkResult, Shared, catalog, sys::STREAMING_FAILED,
};

fn invalid(message: &str) -> SdkError {
    SdkError::new(STREAMING_FAILED as i32, message)
}

fn register(host: &mut Endpoint) -> SdkResult<()> {
    host.call_json(
        catalog::METHOD_MANAGERS_OPERATION_REGISTER_CAPTURE,
        &json!({
            "id": "app.camera", "title": "Camera",
            "plugins": [
                {"id": "app.alternate", "title": "Alternate camera", "replace": true},
                {"id": "app.mark", "title": "Mark first pixel", "after": true}
            ]
        }),
    )
}

// Each SDK capture worker opens, uses and retires its own thread-affine handles.
// Only the database capability and the open counter cross threads.
thread_local! {
    static OPERATION: RefCell<Option<Endpoint>> = const { RefCell::new(None) };
    static CAMERA: RefCell<Option<Endpoint>> = const { RefCell::new(None) };
}

fn camera(method: &str, input: &[u8], opens: &AtomicUsize) -> SdkResult<Vec<u8>> {
    match method {
        "operation.app.camera.open" | "operation.app.alternate.open" => {
            let mut source = Endpoint::open(catalog::DOMAIN_CAPTURE, &[])?;
            let width = if method == "operation.app.camera.open" {
                opens.fetch_add(1, Ordering::Relaxed);
                8
            } else {
                16
            };
            source.call(
                catalog::METHOD_CAPTURE_BLACK_OPEN,
                format!("[{width},8]").as_bytes(),
            )?;
            CAMERA.set(Some(source));
        }
        "operation.app.camera.owner" | "operation.app.alternate.replace" => {
            let frame = CAMERA.with_borrow_mut(|source| {
                source
                    .as_mut()
                    .ok_or_else(|| invalid("camera not open"))?
                    .call(catalog::METHOD_CAPTURE_BLACK_PACKET, b"1")
            })?;
            // Capture uses a delivery marker, followed by the SDK picture packet.
            let mut reply = vec![1];
            reply.extend(frame);
            return Ok(reply);
        }
        "operation.app.mark.after" => {
            let mut frame = input.to_vec();
            let offset = frame
                .iter()
                .position(|&b| b == b'\n')
                .ok_or_else(|| invalid("missing header"))?
                + 1;
            *frame
                .get_mut(offset)
                .ok_or_else(|| invalid("missing pixels"))? = 42;
            return Ok(frame);
        }
        "operation.app.mark.open" | "operation.app.mark.close" => {}
        "operation.app.camera.close" | "operation.app.alternate.close" => {
            CAMERA
                .take()
                .ok_or_else(|| invalid("camera already closed"))?
                .close()?;
        }
        _ => return Err(invalid("unexpected camera callback")),
    }
    Ok(vec![])
}

fn worker(method: &str, db: &Shared, opens: &Arc<AtomicUsize>) -> SdkResult<Vec<u8>> {
    match method {
        "desktop.capture.init" => {
            let count = opens.clone();
            let mut host = Endpoint::open_shared_with(
                catalog::DOMAIN_MANAGERS,
                br#"{"kind":"host"}"#,
                &[db],
                move |method, input| camera(method, input, &count),
            )?;
            register(&mut host)?;
            host.call_json::<()>(
                catalog::METHOD_MANAGERS_OPERATION_OPEN,
                &json!({"id": "app.camera", "session": null}),
            )?;
            OPERATION.set(Some(host));
        }
        "desktop.capture" => {
            let reply = OPERATION.with_borrow_mut(|host| {
                host.as_mut()
                    .ok_or_else(|| invalid("operation not open"))?
                    .call(catalog::METHOD_MANAGERS_OPERATION_CALL, &[])
            })?;
            return match reply.as_slice() {
                [0] => Ok(vec![]),
                [1, frame @ ..] if !frame.is_empty() => Ok(frame.to_vec()),
                _ => Err(invalid("invalid capture delivery")),
            };
        }
        "desktop.capture.cleanup" => {
            let mut host = OPERATION
                .take()
                .ok_or_else(|| invalid("operation already closed"))?;
            host.call(catalog::METHOD_MANAGERS_OPERATION_CLOSE, &[])?;
            host.close()?;
        }
        _ => return Err(invalid("unexpected desktop callback")),
    }
    Ok(vec![])
}

fn stream(database: &Path) -> Result<(), Error> {
    let mut settings = manager(database, |_, _| Err(invalid("settings do not capture")))?;
    register(&mut settings)?;
    set_enabled(&mut settings, "app.mark", true)?;

    // Keep one timeline while every source restarts its sequence and clock.
    let db = settings.share(catalog::SHARE_MANAGERS_DATABASE)?;
    let opens = Arc::new(AtomicUsize::new(0));
    let count = opens.clone();
    let mut session = Endpoint::open_with(
        catalog::DOMAIN_DESKTOP,
        br#"{"timeout_ms":3000,"cleanup":true}"#,
        move |method, _| worker(method, &db, &count),
    )?;
    let mut last = (0, 0);
    for (id, width) in [("app.camera", 8), ("app.alternate", 16), ("app.camera", 8)] {
        select_provider(&mut settings, "app.camera", id)?;
        session.call_json::<()>(
            catalog::METHOD_DESKTOP_CAPTURE_START,
            &json!({"init": true}),
        )?;
        let meta: Value = session.call_json_empty(catalog::METHOD_DESKTOP_FIRST)?;
        let sequence = meta["sequence"].as_u64().ok_or("missing sequence")?;
        let timestamp = meta["timestamp_ns"].as_u64().ok_or("missing timestamp")?;
        assert!(sequence > last.0 && timestamp > last.1);
        last = (sequence, timestamp);
        assert_eq!(meta["dimensions"], json!([width, 8]));
        // The application can submit this owned picture to its original encoder.
        let image = session.call(catalog::METHOD_DESKTOP_TAKE, &[])?;
        let pixels = image
            .splitn(2, |&b| b == b'\n')
            .nth(1)
            .ok_or("missing frame")?;
        assert_eq!(pixels.len(), width * 8 * 4);
        assert_eq!(pixels[0], 42);
        session.call(catalog::METHOD_DESKTOP_CAPTURE_RETIRE, &[])?;
    }
    session.close()?;
    settings.close()?;
    assert_eq!(opens.load(Ordering::Relaxed), 2);
    println!("Original, replacement and restored capture shared one monotonic session");
    Ok(())
}

#[cfg(all(target_os = "macos", feature = "macos-keychain"))]
fn check_store(key: &str) -> Result<(), Error> {
    // This marker is intentionally public. Real credentials stay private.
    let open = || {
        Endpoint::open(
            catalog::DOMAIN_STATE,
            br#"{"channel":"keychain","id":"org.example.standalone-host"}"#,
        )
    };
    let marker = b"disposable SDK verification";
    let mut first = open()?;
    first.call_json::<()>(
        catalog::METHOD_STATE_SECRET_EXCHANGE,
        &json!({"key":key, "expected":null, "value":marker}),
    )?;
    first.close()?;
    let mut store = open()?;
    let get = json!({"key":key});
    let observed: Option<Vec<u8>> = store.call_json(catalog::METHOD_STATE_SECRET_GET, &get)?;
    store.call_json::<()>(
        catalog::METHOD_STATE_SECRET_EXCHANGE,
        &json!({"key":key, "expected":marker, "value":null}),
    )?;
    let retired: Option<Vec<u8>> = store.call_json(catalog::METHOD_STATE_SECRET_GET, &get)?;
    store.close()?;
    if observed.as_deref() != Some(marker) || retired.is_some() {
        return Err("Keychain round trip failed".into());
    }
    println!("Standalone Keychain record reopened and retired");
    Ok(())
}

fn main() -> Result<(), Error> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let name = format!("desktop-{}-{now}", std::process::id());
    let root = std::env::temp_dir().join(&name);
    fs::create_dir(&root)?;
    let result = stream(&root.join("plugins.db"));
    fs::remove_dir_all(&root)?;
    result?;
    #[cfg(all(target_os = "macos", feature = "macos-keychain"))]
    check_store(&name)?;
    Ok(())
}
