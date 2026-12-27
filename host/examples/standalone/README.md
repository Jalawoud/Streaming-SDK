# Standalone capture host

This example uses the [Rust binding](../../../abi/bindings/rust/README.md)
and links the C ABI runtime into the executable. It needs no display, Android
device or access to capture hardware. Run both examples from the SDK root.

```sh
cargo run --manifest-path host/examples/standalone/Cargo.toml --locked
cargo run --manifest-path host/examples/standalone/Cargo.toml --locked --example android
```

The [host](src/main.rs) requests three `black.packet` frames at a fixed host
timestamp. The [ImageReader example](examples/android.rs) submits two padded
rows and releases the image before polling. It checks that one frame arrives,
the next poll is idle and revocation closes the source.

Both attach a [synchronous hook](src/lib.rs) to the
[capture endpoint](../../../abi/capture.md). The hook borrows local state
through `scoped::with_peer`. It reads validated metadata and copies the
`pixels` view during the callback. A background worker needs its own endpoint
and an owned peer, as in the [desktop example](../../../examples/host-plugins/examples/desktop.rs).
