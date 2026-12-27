//! Attach a typed capture hook to a source on the calling thread.
extern crate streaming_abi as _;

use serde_json::Value;
use streaming_sdk::{Endpoint, Error, Result, catalog, scoped, sys::STREAMING_INVALID, view_bytes};

pub fn with_capture(
    mut frame: impl FnMut() -> Result<Vec<u8>>,
    mut after: impl FnMut(&Value, &[u8]),
    run: impl FnOnce(&mut Endpoint) -> Result<()>,
) -> Result<()> {
    // The source and its hook can borrow local state. Neither may run on a
    // worker thread or outlive the synchronous capture loop.
    scoped::with_peer(
        |method, input| {
            match method {
                "native.frame" => return frame(),
                "hook.typed_capture.check.after" if !input.is_empty() => {
                    let header = input.split(|&b| b == b'\n').next().unwrap();
                    let packet: Value = serde_json::from_slice(header).map_err(|_| {
                        Error::new(STREAMING_INVALID as i32, "invalid frame header")
                    })?;
                    after(&packet["Cpu"], &view_bytes("pixels")?);
                }
                "hook.typed_capture.check.before"
                | "hook.typed_capture.check.after"
                | "native.observe"
                | "capture.cleanup" => {}
                _ => return Err(Error::new(STREAMING_INVALID as i32, "unexpected callback")),
            }
            Ok(vec![])
        },
        |peer| {
            let mut capture = Endpoint::open_with(
                catalog::DOMAIN_CAPTURE,
                br#"{"hooks":{"typed_capture":["check"]}}"#,
                peer,
            )?;
            let result = run(&mut capture);
            capture.call(catalog::METHOD_CAPTURE_CLEANUP, &[])?;
            capture.close()?;
            result
        },
    )
}

#[test]
fn rejected_and_idle_polls_never_reach_the_frame_hook() -> Result<()> {
    let mut source = Endpoint::open(catalog::DOMAIN_CAPTURE, &[])?;
    source.call(catalog::METHOD_CAPTURE_BLACK_OPEN, b"[1,1]")?;
    let mut replies = [
        b"invalid frame".to_vec(),
        vec![],
        source.call(catalog::METHOD_CAPTURE_BLACK_PACKET, b"17")?,
    ]
    .into_iter();
    let mut seen = Vec::new();
    with_capture(
        || Ok(replies.next().unwrap()),
        |image, pixels| {
            assert_eq!(pixels, [0, 0, 0, 255]);
            seen.push(image["timestamp_ns"].as_u64().unwrap());
        },
        |capture| {
            assert!(
                capture
                    .call(catalog::METHOD_CAPTURE_NATIVE_CAPTURE, &[])
                    .is_err()
            );
            assert!(!capture.call_json_empty::<bool>(catalog::METHOD_CAPTURE_NATIVE_CAPTURE)?);
            assert!(capture.call_json_empty::<bool>(catalog::METHOD_CAPTURE_NATIVE_CAPTURE)?);
            Ok(())
        },
    )?;
    assert_eq!(seen, [17]);
    assert!(view_bytes("pixels").is_err());
    source.close()
}
