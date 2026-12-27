//! A synthetic Android ImageReader callback with two padded RGBA rows.
use serde_json::json;
use standalone_host::with_capture;
use streaming_sdk::{Endpoint, Result, catalog};

fn main() -> Result<()> {
    // An app opens this endpoint only after receiving MediaProjection consent.
    let mut source = Endpoint::open(catalog::DOMAIN_CAPTURE, &[])?;
    source.call(catalog::METHOD_CAPTURE_ANDROID_OPEN, &[])?;
    {
        // The Image owns the original plane. Its final row has no padding.
        let plane = [
            255, 0, 0, 255, 0, 255, 0, 255, 99, 99, 99, 99, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let image = json!({
            "width": 2, "height": 2, "row_stride": 12, "pixel_stride": 4,
            "color": {"space": "Srgb", "range": "Full", "hdr": null},
            "sequence": 7, "timestamp_ns": 42000,
        });
        let mut packet = image.to_string().into_bytes();
        packet.push(b'\n');
        packet.extend(plane);
        assert_eq!(
            source.call(catalog::METHOD_CAPTURE_ANDROID_SUBMIT, &packet)?,
            br#""Queued""#
        );
    }

    // The Image is closed. The host receives the newest owned frame once.
    let mut observed = 0;
    let result = with_capture(
        || source.call(catalog::METHOD_CAPTURE_ANDROID_CAPTURE, &[]),
        |image, pixels| {
            assert_eq!(image["width"], 2);
            assert_eq!(image["height"], 2);
            assert_eq!(image["sequence"], 7);
            assert_eq!(image["timestamp_ns"], 42_000);
            assert_eq!(image["planes"][0]["stride"], 8);
            assert_eq!(pixels.len(), 16);
            assert_eq!(&pixels[8..12], &[0, 0, 255, 255]);
            observed += 1;
        },
        |capture| {
            assert!(capture.call_json_empty::<bool>(catalog::METHOD_CAPTURE_NATIVE_CAPTURE)?);
            assert!(!capture.call_json_empty::<bool>(catalog::METHOD_CAPTURE_NATIVE_CAPTURE)?);
            Ok(())
        },
    );
    // Close on stop or revocation, even if an image is still pending.
    source.call(catalog::METHOD_CAPTURE_ANDROID_CLOSE, &[])?;
    source.close()?;
    result?;
    assert_eq!(observed, 1);
    println!("Imported a padded 2x2 RGBA image as a 16-byte capture frame.");
    Ok(())
}
