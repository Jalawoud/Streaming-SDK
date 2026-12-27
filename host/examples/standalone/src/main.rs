//! Exercise a host's capture loop without desktop permissions or hardware.
use serde_json::json;
use standalone_host::with_capture;
use std::cell::Cell;
use streaming_sdk::{Endpoint, Result, catalog};

fn main() -> Result<()> {
    let mut scope = Endpoint::open(
        catalog::DOMAIN_DIAGNOSTICS,
        br#"{"owner":"standalone-host","sink":"stderr"}"#,
    )?;
    let mut source = Endpoint::open(catalog::DOMAIN_CAPTURE, &[])?;
    source.call(catalog::METHOD_CAPTURE_BLACK_OPEN, b"[64,32]")?;
    let observed = Cell::new(0);
    scope.call(catalog::METHOD_DIAGNOSTICS_LIFECYCLE_STARTED, &[])?;
    let result = with_capture(
        // Supply a fixed host clock. The SDK generates pixels, sequence and color.
        || source.call(catalog::METHOD_CAPTURE_BLACK_PACKET, b"42000"),
        |image, pixels| {
            assert_eq!(image["format"], "Rgba8");
            assert_eq!(image["width"], 64);
            assert_eq!(image["height"], 32);
            assert_eq!(image["timestamp_ns"], 42_000);
            assert_eq!(
                image["color"],
                json!({"space":"Srgb","range":"Full","hdr":null})
            );
            assert_eq!(pixels, [0, 0, 0, 255].repeat(64 * 32));
            observed.set(image["sequence"].as_u64().unwrap());
        },
        |capture| {
            for sequence in 1..=3 {
                assert!(capture.call_json_empty::<bool>(catalog::METHOD_CAPTURE_NATIVE_CAPTURE)?);
                assert_eq!(observed.get(), sequence);
            }
            Ok(())
        },
    );
    source.call(catalog::METHOD_CAPTURE_CLEANUP, &[])?;
    source.close()?;
    assert_eq!(
        scope.call_json_empty::<String>(catalog::METHOD_DIAGNOSTICS_LIFECYCLE_FINISH)?,
        "finished"
    );
    scope.close()?;
    result?;
    println!("Captured and verified three frames through a host hook. Provider released.");
    Ok(())
}
