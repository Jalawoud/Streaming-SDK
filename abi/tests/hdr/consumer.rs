use std::{fs, io::Write, sync::Arc};
use streaming_sdk::{Endpoint, with_native_view};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let context = Arc::new(1u8);
    let frame = Arc::new(2u8);
    let mut endpoint = Endpoint::open_with("hdr", b"{}", |event, _| {
        // SAFETY: run.sh uses the CPU fixture. Its private images are host
        // allocations, valid for this callback. Never dereference real CUDA data.
        unsafe {
            match event {
                "hdr.authorize" => with_native_view("context", "cuda.context", |addr, n| {
                    assert!(!addr.is_null() && n == 0);
                })?,
                "hdr.produce" => with_native_view("image", "cuda.rgba8", |addr, n| {
                    assert_eq!(n, 1144);
                    addr.cast_mut().cast::<u8>().write(0x34);
                })?,
                "hdr.output" => with_native_view("image", "cuda.rgb10a2", |addr, n| {
                    assert_eq!(n, 1144);
                    std::io::stdout()
                        .write_all(&[addr.cast::<u8>().read()])
                        .unwrap();
                })?,
                _ => panic!("unexpected callback {event}"),
            }
        }
        Ok(b"true".to_vec())
    })?;
    // SAFETY: fixture-only opaque handles are backed by stable Arc allocations.
    unsafe {
        endpoint.bind_native(
            "gpu",
            "cuda.context",
            Arc::as_ptr(&context).cast(),
            0,
            context.clone(),
        )?;
        endpoint.bind_native(
            "work",
            "cuda.frame",
            Arc::as_ptr(&frame).cast(),
            0,
            frame.clone(),
        )?;
    }
    assert_eq!(
        endpoint.call("open_in_current_context", &fs::read("private.json")?)?,
        br#"{"Ok":{"packed":false,"staging":null}}"#
    );
    endpoint.unbind("gpu")?;
    assert_eq!(Arc::strong_count(&context), 2);
    assert_eq!(
        endpoint.call("process", &fs::read("frame.json")?)?,
        br#"{"Ok":{"pending":false}}"#
    );
    endpoint.unbind("work")?;
    assert_eq!(Arc::strong_count(&frame), 1);
    endpoint.close()?;
    assert_eq!(Arc::strong_count(&context), 1);
    Ok(())
}
