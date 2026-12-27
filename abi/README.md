# Streaming SDK C API

Use [streaming.h](include/streaming.h) to open an SDK component, call operations
and close the component. Every binding in this directory calls the same C
symbols. The runtime is written in Rust. The public Rust wrapper can link a
prebuilt shared library or use the [embedded example](examples/rust-embedded)
to resolve the C symbols inside a Rust binary.

## Build and test

Use the [runtime dependencies](../runtime/README.md) for the full build.
Run these commands in this directory.

```sh
cargo build --locked --all-features
cargo test --locked --all-features
tools/check-bindings.sh c cpp rust python
tools/check-workers.sh
```

The default build includes plugin management. Use `--no-default-features`
for a smaller host build. The `client` feature links the player and
`vibeshine-encode` enables the FFmpeg backend. The full build also links
the [stream compatibility library](../runtime/streaming/Cargo.toml).
Review the licenses of linked components when distributing a build.

Run `tools/check-bindings.sh` without arguments for all bindings on Linux.
It needs the language toolchains, CMake, a JDK and Kotlin compiler, .NET 8,
Go with cgo, Python and Swift. For Objective-C on Linux supply
`GNUSTEP_OBJC_INCLUDE` as described in the Apple tests. Set
`STREAMING_ABI_LIB_DIR` when using a nondefault Cargo target directory.
Shared tests read [the same requests and expected bytes](tests/vectors.tsv).
The worker check starts local processes and decodes the same frame through a
C host and a separate Python worker. For declaration-level review see the
[API inventory](inventory.md).

## Bindings

[C](tests/abi.c) · [C++17](bindings/cpp/README.md) · [Rust](bindings/rust/README.md) ·
[Java and Kotlin](bindings/jvm/README.md) · [Swift and Objective-C](bindings/apple/README.md) ·
[C#](bindings/csharp/README.md) · [Python](bindings/python/README.md) · [Go](bindings/go/README.md)

```rust
use streaming_sdk::{Endpoint, Result};

fn available() -> Result<Vec<String>> {
    let mut sdk = Endpoint::open("bridge", b"{}")?;
    sdk.call_json("domains", &())
}
```

Each domain defines its configuration, methods and callback protocol. Call
`bridge.domains` by opening `bridge` and passing `domains` as the method.
It returns the domains compiled into the library. It grants no permissions.
The bridge also supports binary `echo` and `invoke` for testing callbacks.

## Operation reference

| Area | Contracts |
| --- | --- |
| Host startup and permissions | [Admission](admission.md), [application and library](application.md), [security and sandbox](security.md), [updates](updates.md) |
| Stream pipeline | [Sessions](session.md), [desktop](desktop.md), [input and capture](capture.md), [audio](audio.md), [encoders](encoder.md), [encoder selection](registry.md) |
| Extensions | [Hooks](hooks.md), [services](interfaces.md), [protocols](protocol.md), [network](network.md), [state and settings](state.md) |
| Diagnostics | [Outcomes and traces](diagnostics.md), [reporting](reporting.md) |
| Viewer | [Client runtime](client.md), [timing and presentation](viewer.md), [packet handling and controllers](transport.md) |
| Plugin management | [Managers](managers.md), [host graph](extensions.md), [broker](broker.md), [packages](packages.md), [repositories](repository.md), [negotiation](negotiation.md), [native providers](native.md), [logs](logs.md) |

## Ownership and authority

An endpoint belongs to its opening thread. Keep application and SDL operations
on the main thread. A callback may run on another SDK thread. Return one reply
before leaving the callback. Keep the callback context alive until its final
release, even if the original endpoint has closed. Close explicitly to observe
errors. Follow each component's cleanup protocol before closing. A failed
operation can carry a diagnostic in a successful transport reply. Inspect the
domain result and forward audit identifiers without changing the decision.

The C interface is for trusted application code. A caller able to load native
code already runs inside the application. Never route arbitrary guest domain
names, method names, paths, grant documents or channel descriptors to it.
Use the existing signed worker, broker and sandbox for isolated plugins.
Host policy determines the outcome of launch and recovery.

Version 1 uses UTF-8 identifiers and length-delimited bytes. Control payloads
generally use JSON and media methods can carry raw binary data. Treat all
spans as borrowed for the duration of the callback. The wrappers copy results.
Use the [portable ABI](../host/portable/README.md) and [native client headers](../client/include)
for existing borrowed GPU views and native device interfaces.

## Migration status

This is an additive interface. Existing Rust crates and the earlier native
provider ABIs remain available. The bindings expose generic operations and
callbacks. The language tests cover selected control calls and lifecycle
behavior. They do not establish equivalence for every Rust declaration or
every platform. Consult the individual contracts before porting a provider
that relies on hardware handles, custom Rust closures or worker-specific grants.
