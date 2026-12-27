# Android host frames

Use the [capture endpoint](../abi/capture.md#android-imagereader) to pass
the latest app-supplied `RGBA_8888` image to a host. The
[Rust example](examples/standalone/examples/android.rs) embeds the base
`streaming-abi` profile and uses [`streaming-sdk`](../abi/bindings/rust/README.md).
Java and Kotlin use the [JVM binding](../abi/bindings/jvm/README.md)
with the same operation names. The application owns the display, projection
and image lifetime.

## The app owns the projection

1. Start from a visible user action. Ask for [MediaProjection consent](https://developer.android.com/media/grow/media-projection#user-consent)
   with `createScreenCaptureIntent()` for **every session**. If the user
   cancels, stop. Use each authorization for one projection and one
   `createVirtualDisplay()` call. Never save or replay the consent result.
2. Follow the [media projection foreground service requirements](https://developer.android.com/develop/background-work/services/fgs/service-types#media-projection).
   Declare the `mediaProjection` service type and the required permissions,
   including `FOREGROUND_SERVICE` and `FOREGROUND_SERVICE_MEDIA_PROJECTION`
   for current targets. After consent, bring the service to the foreground
   with a visible notification before calling `getMediaProjection()`.
3. Register `MediaProjection.Callback.onStop()` before creating the virtual
   display. Route the approved content to the app's `ImageReader` surface.
   Respect the user's choice of window or screen. Resize the existing
   virtual display and update the surface when the shared area changes.
4. Stop accepting images immediately on stop, failure and in `onStop()`.
   Revoke the handoff with `android.close` on the endpoint's owner thread.
   Offer a stop action that also calls `MediaProjection.stop()`. Stop
   downstream delivery and discard frames already handed to the host.
   Detach the listener and let in-flight callbacks finish before releasing
   their images, the virtual display, surface and reader. Stop the foreground
   service and update the UI. Make cleanup safe to call twice.

## Connect the image callback to the host

After each authorization, open a fresh `capture` endpoint and call
`android.open` with empty input. Serialize submissions, polls and revocation
on that endpoint's opening thread. Discard queued work from older projections.

1. Call `android.submit` with one UTF-8 JSON line, a line feed byte and
   the original plane bytes. The JSON result is `"Queued"` or
   `"Replaced"`. A rejected submission leaves the last valid image pending.
2. Call `android.capture` with empty input to take the newest accepted
   [CPU frame](../abi/encoder.md#media-packets). An empty successful result means idle.
   The [standalone hook](examples/standalone/src/lib.rs) passes that packet to
   `native.frame` and copies the borrowed `pixels` view during its callback.
3. Call `android.close` with empty input to discard any pending image.
   Close the endpoint on its owner thread. Submitting or polling a revoked
   handoff fails. Starting a new projection requires fresh consent.

This Kotlin example exercises the whole handoff with one synthetic row.
The eight visible bytes are enough because the last row needs no trailing
padding. In a live application, keep the endpoint open for the projection
and run all image submissions and polls on its owner thread.

```kotlin
import com.vibeshine.streaming.*

fun sampleFrame(): ByteArray = withEndpoint("capture") { source ->
    source("android.open")
    try {
        val header = """{"width":2,"height":1,"row_stride":12,"pixel_stride":4,"sequence":7,"timestamp_ns":42000}"""
        val plane = byteArrayOf(-1, 0, 0, -1, 0, -1, 0, -1)
        source("android.submit", (header + "\n").encodeToByteArray() + plane)
        source("android.capture")
    } finally {
        source("android.close")
    }
}
```

### Rust provider contract

The underlying [ImageReader adapter](src/stream/android.rs) implements the
one-frame handoff. A provider working directly with a Rust scope and hooks
creates its sender and provider together.

```rust
let (sender, provider) = vibeshine_sdk::stream::android::capture_session(&scope.context());
let mut capture = hooks.wrap(provider);
```

Keep the sender in the image listener and call `sender.close()` on revocation.
Submit images in callback order with
`sender.submit(layout, bytes, sequence, timestamp_ns)`. `Submission::Queued`
fills an empty slot. `Submission::Replaced` supersedes an unread frame so
a slow consumer never accumulates a backlog. Invalid input leaves a valid
pending frame in place.

Polling `CaptureProvider::capture` returns `Ok(Some(frame))` once per
delivered image or `Ok(None)` while idle. Closing the sender, dropping
either end or cleaning up the provider permanently discards pending images.
Late submissions and subsequent polls fail with `EncoderErrorKind::Unavailable`.
The provider explains this local failure to the host, which owns stream
policy. Starting again requires fresh consent and a new pair.

## Import one frame

Acquire a recent image with [`ImageReader.acquireLatestImage()`](https://developer.android.com/reference/android/media/ImageReader#acquireLatestImage()).
Treat a missing image as idle. While the image remains open, check the format,
crop and dimensions, then pass the first visible pixel and the valid bytes
remaining in the [plane buffer](https://developer.android.com/reference/android/media/Image.Plane).
Use the plane's **byte** strides and visible width and height. Check signed
platform values before converting them to unsigned fields. Map the
[image timestamp](https://developer.android.com/reference/android/media/Image#getTimestamp())
to the same monotonic nanosecond clock as the host. Omit the optional
`color` field if the source color space and range are unknown.

For direct conversion without a pending slot, call `android.frame` with the
same input format as `android.submit`. Both paths pack the visible RGBA rows
and preserve channel order, alpha and color metadata. Overlapping or
incomplete rows and arithmetic overflow return `STREAMING_INVALID`.
Keep the plane valid until the call returns. Close each image in a
`finally` block or equivalent guard on both success and failure. After a
successful submission the image can close before the next poll.

When probing an encoder, use `FrameKind::Cpu(PixelFormat::Rgba8)` as the
input kind. See the [MediaCodec and provider matrix](../modules/host/README.md)
for optional native encoding dependencies and device checks.

## Run without a display

The [standalone example](examples/standalone/examples/android.rs) uses two
synthetic rows with padding omitted after the final pixel. It checks the
owned frame through a capture hook, polls the idle slot and closes the session.
From the SDK root, run these commands locally without projection permission
or an Android device.

```sh
cargo run --manifest-path host/examples/standalone/Cargo.toml --example android --locked
cargo test --manifest-path host/Cargo.toml --test android_capture --test platform_capture --locked
```

For an ARM64 build on Linux x86-64, set `ANDROID_NDK_HOME` to your Android
NDK installation. Configure the C compiler, archiver and Rust linker in
the same shell.

```sh
rustup target add aarch64-linux-android
tools="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin"
export CC_aarch64_linux_android="$tools/aarch64-linux-android26-clang"
export AR_aarch64_linux_android="$tools/llvm-ar"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CC_aarch64_linux_android"
cargo build --target aarch64-linux-android --manifest-path host/examples/standalone/Cargo.toml --locked --bins --examples
```

With a test runner configured for this target, add `--target aarch64-linux-android`
to the local run and test commands to exercise the Android binaries.

For release builds, check [Android's 16 KiB page size guidance](https://developer.android.com/guide/practices/page-sizes).
NDK r28 and later use compatible ELF alignment by default. With r27, pass
both linker options when configuring a standalone Rust toolchain.

```sh
flags="-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-z,common-page-size=16384"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="${CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS:+$CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS }$flags"
cargo build --manifest-path host/examples/standalone/Cargo.toml --example android --release --locked --target aarch64-linux-android
```

Verify the alignment of every native library and the final app package
before testing on a 16 KiB device.
