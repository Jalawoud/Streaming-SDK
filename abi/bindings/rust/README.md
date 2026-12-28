# Rust bindings

Use the `streaming-sdk` crate with the [Streaming C ABI](../../include/streaming_sdk.h).
The public `sys` module contains raw declarations. The safe `Endpoint` wrapper
calls these symbols for all operations, including peer registration and release.

For shared and embedded builds, keep the SDK's own Cargo workspaces separate.
If your app uses a workspace, add the SDK checkout path to its `exclude` list.
Use the path relative to the workspace root, shown here for `sdk/`.

```toml
[workspace]
exclude = ["sdk"]
```

To try a callback, send bytes to the bridge and return them unchanged.

```rust
use streaming_sdk::{Endpoint, Result, catalog};

fn roundtrip() -> Result<Vec<u8>> {
    let mut endpoint = Endpoint::open_with(catalog::DOMAIN_BRIDGE, b"{}", |method, data| {
        assert_eq!(method, "invoke");
        Ok(data.to_vec())
    })?;
    let bytes = endpoint.call(catalog::METHOD_BRIDGE_INVOKE, &[0, 255, 42])?;
    endpoint.close()?;
    Ok(bytes)
}
```

The generated `catalog` module supplies domain, operation, prefix and shared
capability names. Availability depends on the loaded SDK features.
Use `Endpoint::open` when no callback is required. An empty configuration
selects `{}`. Call `bridge` method `domains` to discover compiled domains.
Use `call` for byte payloads and `call_json` for typed Serde control messages.
For an operation with empty input and a JSON reply, use
`let domains: Vec<String> = bridge.call_json_empty("domains")?;`.
Passing `&()` to `call_json` sends the four bytes of JSON `null`.
With the default `json` feature, `reporting::reason(code)` returns the SDK's
registered reason, log-safe summary and default classification through
[reporting](../../reporting.md). An unknown code yields `Ok(None)`.
Disable `json` to use the byte API without dependencies.

Keep each endpoint on the opening thread. Dropping it closes it automatically.
Call `close` explicitly to inspect cleanup failures. An error retains the C
status code and diagnostic text. A peer closure must be `Send + Sync + 'static`.
It may be invoked concurrently and is released when its last registration
ends. Return a nonzero `Error` for peer failures. With unwind enabled, peer
panics become `STREAMING_PANIC`. Use only trusted native libraries and
configurations, as the library runs inside the application process.

For a synchronous operation on the opening thread, `scoped::with_peer`
can lend an `FnMut` visitor that borrows locals. The retained proxy rejects
worker-thread calls, reentry and calls after scope exit. A visitor panic
revokes it immediately. Use `open_with` directly with an owned callback for
providers that dispatch asynchronously.

## Signed worker interfaces

The default `json` feature includes [typed worker methods](src/interfaces.rs)
over the [interfaces](../../interfaces.md), [state](../../state.md) and
[diagnostics](../../diagnostics.md) domains. The C implementation owns stdio,
scope and diagnostic delivery. Use `Worker::run` for a one-shot consumer and
`publish` for a dedicated provider. Enable `host-api` on `streaming-abi` for embedded workers.
A shared client crate depends on `streaming-sdk` and leaves linking to the
executable.

Check `Worker::supports_reported_invocation` before choosing `call_reported`
or `call`. A transport error may follow a side effect. Check a reported
decision with `Decision::check_result` against the decoded operation result.
Use `Warning::decision` to carry explanations in callback completions and
`Warning::record` for separate diagnostics such as cleanup failures.

## Resources and callback services

Use `bind_bytes` for an immutable copy and `unbind` to remove a slot. A
successful replacement preserves the lifetime of existing users. A granted
byte view can be copied with `view_bytes` on the active peer thread. Use
`service` to call a reverse service during that same callback.

```rust
use streaming_sdk::{Endpoint, Result, service, view_bytes};

fn scoped() -> Result<()> {
    let mut bridge = Endpoint::open_with("bridge", b"", |_, input| {
        assert_eq!(view_bytes("payload")?, input);
        service("echo", input)
    })?;
    bridge.bind_bytes("blob", &[0, 255])?;
    assert_eq!(bridge.call("resource", b"blob")?, b"2");
    assert_eq!(bridge.call("scoped", &[0, 255])?, [0, 255]);
    bridge.unbind("blob")?;
    bridge.close()
}
```

Only trusted native integrations should use unsafe `bind_native` and
`with_native_view`. A native slot takes the resource kind, address, length in
bytes and an `Arc` owner. Keep storage and any backing code valid across all
uses, including final release on another thread after close. A borrowed view
must stay within the inspecting callback. Never translate a serialized
address into a native registration. See the
[resource contract](../../include/streaming_resources.h).

On Windows, the trusted embedding host can register a one-use
`Endpoint::bind_windows_launch` callback. It receives the application ID,
rendezvous and normalized options, then transfers an `OwnedHandle` on success.
The host remains responsible for live authorization, job membership, identity,
placement and cleanup under the [application contract](../../application.md).

## Share a service across threads

`Shared` is cloneable. Treat it as an explicit grant. The receiving thread
opens its own endpoint with `open_shared` or `open_shared_with`. Pass up to
64 ordinary services and at most 65 handles including callback runtime tokens.
No peer callback is inherited.

```rust
use streaming_sdk::{Endpoint, Result};

fn shared() -> Result<Vec<u8>> {
    let mut source = Endpoint::open("bridge", b"")?;
    source.call("set", b"message")?;
    let store = source.share("store")?;
    source.close()?;
    std::thread::spawn(move || {
        let mut reader = Endpoint::open_shared("bridge", b"", &[&store])?;
        drop(store);
        reader.call("get", b"")
    }).join().unwrap()
}
```

## Present a borrowed frame

`presentation::with_present_hook` wraps a presenter with a `PresentHook`.
The [scoped C callback](../../include/streaming_present.h) runs on the calling
thread. The frame and error stay in Rust and can contain local borrows. Call
`next(frame)` once to forward a frame and inspect the result, or return
`Ok(Submission::Skipped)` to drop it. Hook and presenter panics resume on
the Rust side when unwinding is enabled.

```rust
use streaming_sdk::presentation::{PresentHook, Submission, with_present_hook};

struct SkipEmpty;
impl<'a> PresentHook<&'a [u8], ()> for SkipEmpty {
    fn submit(
        &mut self,
        frame: &'a [u8],
        next: impl FnOnce(&'a [u8]) -> Result<Submission, ()>,
    ) -> Result<Submission, ()> {
        if frame.is_empty() {
            return Ok(Submission::Skipped);
        }
        next(frame)
    }
}

let pixels = vec![1, 2, 3];
let mut submit = with_present_hook(|_| Ok(Submission::Accepted), SkipEmpty);
assert_eq!(submit(&[]), Ok(Submission::Skipped));
assert_eq!(submit(&pixels), Ok(Submission::Accepted));
```

`presentation::timing_feed::StatsLayout` delegates validation and defaults
to the [viewer](../../viewer.md). Timing records are available with either
feature configuration. The `json` feature adds Serde support. Maintainers
can run `python3 tools/timing_types.py --check` to check the generated
records against the SDK's wire contract.

## Link a shared library

Build the SDK or use an existing SDK library. From this directory on Linux,
run the following with the SDK library directory in both search paths.

```sh
cargo build --manifest-path ../../Cargo.toml --locked
export STREAMING_ABI_LIB_DIR="$(cd ../../target/debug && pwd)"
export LD_LIBRARY_PATH="$STREAMING_ABI_LIB_DIR${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
cargo test --locked
cargo test --locked --no-default-features
```

When testing a release library, give the Rust binding its own build directory
with `cargo test --target-dir ./target`. Cargo prepends its debug output to
the loader path. A shared target directory can select an older debug SDK.
The full [conformance suite](../../README.md#run-conformance-checks-on-linux)
isolates the binding tests automatically.

On Windows MSVC, set `STREAMING_ABI_LIB_DIR` to the directory containing
Cargo's `streaming_abi.dll.lib`. The binding prefers this DLL import library
when Cargo's static archive `streaming_abi.lib` is alongside it. An SDK
package can also supply the import library as `streaming_abi.lib` alone.
Without the variable, MSVC searches its usual library paths for
`streaming_abi.lib`. Put `streaming_abi.dll` beside the executable or on
`PATH` at runtime.

On other targets supply the appropriate platform loader path and import
library. The native layout test uses a C11 compiler on non-MSVC targets.
Set `CC` to the compiler executable if needed. To regenerate `src/sys.rs`,
install `bindgen-cli` 0.73.2 and run `sh generate.sh`. Compare to the header
with `sh generate.sh --check`. Consumers do not need bindgen.

## Embed the runtime

An application can instead provide the same C symbols at final link time.
Enable `embedded` in that application and add the runtime as a link provider
with `extern crate streaming_abi as _;`. See the
[embedded Rust example](../../examples/rust-embedded/src/lib.rs). Test that
configuration from here with the following command.

```sh
cargo test --manifest-path ../../examples/rust-embedded/Cargo.toml --locked
```
