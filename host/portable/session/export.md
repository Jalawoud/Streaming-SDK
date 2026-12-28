# Export an existing Rust session provider

Use [`Hooks::start`](src/export.rs) when your plugin already implements
[`SessionHooks`](../../src/session.rs). The wrapper publishes its existing
`prepare`, `event` and `cleanup` methods through the same C entry point used
by C++ and Swift plugins. A single built library works across hosts with
the same OS, architecture and compatible native dependencies.

## Build a library

In your plugin's Cargo manifest, set the library type to `cdylib`. Point
both dependencies at the same SDK checkout. This example places the plugin
and `Streaming-SDK` in sibling directories.

```toml
[lib]
crate-type = ["cdylib"]

[dependencies]
streaming-host-sdk = { path = "../Streaming-SDK/host" }
streaming-portable-session = { path = "../Streaming-SDK/host/portable/session" }
```

In the plugin library, wrap your existing factory. Create one instance per
call. Bind the logger to a fixed plugin identifier.

```rust
use streaming_portable_session::{export::Hooks, export_plugin};
use streaming_host_sdk::logging::Logger;

export_plugin!(|| Hooks::start(
    Logger::stderr("studio.controller"),
    |_context| Ok(Controller::default()),
));
```

Build with `cargo build --release`. Only give the resulting native library
and its dependencies to hosts that explicitly trust the code. A host
running native plugins gives them its own process privileges.

## Check the same binary

From the SDK root, build the [controller example](examples/portable_hooks.rs)
and run the adapter's tests.

```sh
cargo build --locked -p streaming-portable-session --release --example portable_hooks
cargo test --locked -p streaming-portable-session --test export
```

On Linux the resulting shared library is
`target/release/examples/libportable_hooks.so` under Cargo's target directory.
The example adds the conformance suite's optional `example.session/1`
phase query around the existing session provider. The [C host](../tests/conformance.c)
can load it directly. Both Streaming hosts can apply the same 4,096 stick
deadzone, inverted right Y axis and 50% rumble setting.

## Callback ownership

The adapter runs each instance on its own thread. The factory, callbacks,
cleanup and drop share one provider scope. Reserve resources and register
rollback through the supplied context before acquiring additional resources.
Every hook settles its own SDK decision. The adapter exports that outcome
and its audit ID independently of diagnostic delivery. A malformed success
cannot contribute a plan.

Keep callbacks brief. Preparation waits up to 100 ms and each startup,
notification or retirement wait is bounded at 250 ms. A host can apply
a shorter deadline. A late callback may still finish on its own thread.
Cleanup trouble produces a warning and leaves completed calls intact.
The loading runtime must keep native code resident while a provider or
helper could still be running.

This bridge covers in-process session hooks. A signed worker executable
still requires its own broker, package approval, grants and service channels.
An existing provider that reads worker-private settings needs an explicitly
supplied settings source when embedded. There is no automatic network,
device, service or media grant.
