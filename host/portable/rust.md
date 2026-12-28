# Rust hosts and plugins

Add a Cargo path dependency on this directory. The package is `streaming-portable`. It has its own workspace and builds without the Streaming application. Rust hosts and plugins exchange the same [v1 C layouts](include/streaming_portable.h) as the other bindings. Use `streaming_portable::bindings` for ownership and typed callbacks.

## Embed a plugin

```rust
use streaming_portable::bindings::*;

struct Controller;
impl Plugin for Controller {
    fn prepare(&mut self, stream: &Stream, _: Services<'_>) -> Reply<Plan> {
        Ok(Completion::fulfilled(Plan {
            stick_deadzone: stream.controller.then_some(4096),
            ..Plan::default()
        }))
    }
}

fn main() -> Result<(), Error> {
    let mut host = Host::attach(Controller)?;
    let stream = Stream { controller: true, ..Stream::default() };
    assert_eq!(host.prepare(&stream)?.value.stick_deadzone, Some(4096));
    assert_eq!(host.event(&stream, Phase::Connected)?.outcome, Outcome::Fulfilled);
    assert_eq!(host.close()?.outcome, Outcome::Fulfilled);
    Ok(())
}
```

A host owns a single instance. Callbacks run synchronously and serially. Move the handle to a supervised owner thread if the application needs deadlines. Explicit `close` reports cleanup diagnostics and consumes the handle even on failure. Dropping the handle performs best-effort cleanup. Log cleanup errors separately and preserve the original operation result.

A plan is a suggestion. An absent field keeps the host's current behavior. Neither a plan nor a failed callback can authorize device access, reject a request or end a stream.

For a linked C plugin, pass its factory directly to `Host::create_with`. The symbol name is up to the host and plugin. Each successful call creates an independent instance. [Factory tests](tests/rust_factory.rs) cover startup and cleanup.

```rust,no_run
use streaming_portable::bindings::{Diagnostic, Error, Host};
use streaming_portable::ffi::{vs_plugin, vs_status};

unsafe extern "C" {
    fn controller_entry(abi: u32, size: usize, plugin: *mut vs_plugin) -> vs_status;
}

fn open_linked(log_cleanup_warning: impl FnOnce(Diagnostic)) -> Result<Host, Error> {
    // SAFETY: this linked factory and every callback obey the v1 ABI.
    // The code stays resident until its instance is destroyed.
    unsafe { Host::create_with(controller_entry, log_cleanup_warning) }
}
```

## Share a plugin with another host

Set `crate-type = ["cdylib"]` under `[lib]` in the plugin's manifest. Export one factory in the plugin crate using `streaming_portable::export_plugin!(|| Ok(Controller));`. The factory creates a fresh instance each time. Session-only plugins also accept a v1 host that supplies just the session table prefix. Plugins requiring media reject that shorter table before running their factory. The binding catches unwinding Rust panics and returns a local failure. Abort-on-panic builds and native crashes can still end the process.

The [example plugin](examples/rust_session_plugin.rs) exposes the same profile and `example.session/1` phase query as the C fixture. Build it and run the Rust host's cross-language checks from this directory on Linux.

```sh
cargo build --locked --offline --example rust_session_plugin
STREAMING_TEST_PORTABLE_PLUGIN="$PWD/target/debug/examples/librust_session_plugin.so" \
  cargo test --locked --offline --test rust_host -- --include-ignored
```

Use the actual target directory if you set `CARGO_TARGET_DIR`. The corresponding library names on macOS and Windows are `librust_session_plugin.dylib` and `rust_session_plugin.dll`. The fixture variable belongs to the test process.

For a dynamic plugin, create a `TrustedLibrary` only after verifying the operator-approved installation and dependencies. The path must be absolute and UTF-8. Loading runs native code with the host's full OS authority. The loader keeps the image resident for the life of this process. Restart to use a replacement.

```rust,no_run
use std::path::Path;
use streaming_portable::bindings::{Diagnostic, Error, Host, TrustedLibrary};

fn open_controller(log_cleanup_warning: impl FnOnce(Diagnostic)) -> Result<Host, Error> {
    let approved_path = Path::new("/opt/trusted/libcontroller.so");
    // SAFETY: this deployment protects the library and its dependencies.
    // Their constructors and exported functions honor the v1 ABI.
    let library = unsafe { TrustedLibrary::new(approved_path) };
    Host::load_trusted_with(library, log_cleanup_warning)
}
```

`Host::load_trusted` and `Host::create` discard rollback warnings. Production hosts should use `load_trusted_with` or `create_with` and preserve any audit receipt separately from the startup failure.

## Report results and serve methods

Return `Completion::fulfilled(value)` for an ordinary response, including an explicit idle result. A successful change uses `Outcome::Fallback` or `Outcome::Degraded` with a `Diagnostic`. A local failure returns `Error`. Include a log-safe cause and effect, each a single line of up to 255 UTF-8 bytes. Preserve existing audit IDs with `with_audit_id`. The host should deliver each changed result to its scoped logger even when another provider can take over. Keep user content and request bytes out of logs.

`host.invoke(request, output)` calls `Plugin::invoke`. For the reverse direction, pass a `Service` implementation or closure to `prepare_with` or `event_with`. The plugin receives `Services<'_>` only for that callback. Check the interface ID, major version, operation and grants before dispatching. Borrow the supplied input and output buffers for the call and return the exact byte count, including zero. Only read the reported output prefix on success. [Tests](tests/rust_host.rs) cover both directions and audit-preserving denials.

## Observe authorized media

Set `const OBSERVE_MEDIA: bool = true;` in a `Plugin` implementation and implement `observe`. The host checks `host.capabilities().observe()` and independently authorizes media access before calling `host.observe(&stream, media)`. Observation is read-only. A failed observer cannot veto delivery.

`Media::CodedVideo` and `Media::Opus` borrow packet slices. `Media::RawVideo` borrows up to four planes. `Plane::cpu` takes the slice starting at the plane's first byte and its row stride. An empty CPU slice cannot represent a native handle.

On Unix, pass the buffer and optional fence as `BorrowedFd` to `Plane::dma_buf`. The unsafe constructors `Plane::d3d11`, `Plane::cv_pixel_buffer` and `Plane::hardware_buffer` require a verified resource and its live owner. D3D11 uses a shared NT handle. Core Video and Android use retained native pointers. The binding rejects changes to the native format or dimensions before dispatch, including when forwarding to another observer.

Keep the resource ready for the entire callback. Verify the actual device import and layout before reading. Honor DMA-BUF modifiers and acquire fences. Never close, retain or mutate borrowed resources. [Media tests](tests/rust_media.rs) check CPU pointer identity and descriptor handling. Actual GPU access requires separate platform qualification.
