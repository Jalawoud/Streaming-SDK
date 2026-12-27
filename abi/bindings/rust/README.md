# Rust bindings

Use the `streaming-sdk` crate with the [Streaming C ABI](../../include/streaming.h).
The public `sys` module contains raw declarations. The safe `Endpoint` wrapper
calls these symbols for all operations, including peer registration and release.

```rust
use streaming_sdk::{Endpoint, Result};

fn roundtrip() -> Result<Vec<u8>> {
    let mut endpoint = Endpoint::open_with("bridge", b"{}", |method, data| {
        assert_eq!(method, "invoke");
        Ok(data.to_vec())
    })?;
    let bytes = endpoint.call("invoke", &[0, 255, 42])?;
    endpoint.close()?;
    Ok(bytes)
}
```

Use `Endpoint::open` when no callback is required. An empty configuration
selects `{}`. Call `bridge` method `domains` to discover compiled domains.
Use `call` for byte payloads and `call_json` for typed Serde control messages.
Disable the default `json` feature to use the byte API without dependencies.

Keep each endpoint on the opening thread. Dropping it closes it automatically.
Call `close` explicitly to inspect cleanup failures. An error retains the C
status code and diagnostic text. A peer closure must be `Send + Sync + 'static`.
It may be invoked concurrently and is released when its last registration
ends. Return a nonzero `Error` for peer failures. With unwind enabled, peer
panics become `STREAMING_PANIC`. Use only trusted native libraries and
configurations, as the library runs inside the application process.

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
