# Streaming SDK C API

Start with [streaming_sdk.h](include/streaming_sdk.h) or a language binding.
The same Rust runtime implements the versioned C API in both shared and
embedded builds. The public Rust package, `streaming-sdk`, calls those C
symbols too. Its optional Serde support converts JSON at the boundary.

[C](include/streaming_sdk.h) · [C++17](bindings/cpp/README.md) · [Rust](bindings/rust/README.md) ·
[Python](bindings/python/README.md) · [Go](bindings/go/README.md) · [C#](bindings/csharp/README.md) ·
[Java and Kotlin](bindings/jvm/README.md) · [Swift and Objective-C](bindings/apple/README.md)

## Try the same request in C and Rust

Build from this directory with the [native dependencies](../runtime/README.md)
for the selected features. A minimal build with `--no-default-features` also
supports this example.

```sh
cargo build --locked --all-features
export STREAMING_ABI_LIB_DIR="$(cd target/debug && pwd)"
export LD_LIBRARY_PATH="$STREAMING_ABI_LIB_DIR${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
```

Both examples print the JSON array of domains in the linked build. Save the
C version as `domains.c` and compile on Linux with
`cc -std=c11 -Iinclude domains.c -L"$STREAMING_ABI_LIB_DIR" -lstreaming_abi -o domains`.

```c
#include <stdio.h>
#include "streaming_sdk.h"

#define TEXT(s) ((streaming_bytes){(const uint8_t *)(s), sizeof(s) - 1})
static void print_bytes(void *ctx, streaming_bytes data) {
    if (data.len) fwrite(data.data, 1, data.len, ctx);
    fputc('\n', ctx);
}

int main(void) {
    streaming_endpoint *bridge = NULL;
    int status = streaming_open_v1(TEXT(STREAMING_DOMAIN_BRIDGE), TEXT(""),
                                   NULL, &bridge, print_bytes, stderr);
    if (status != STREAMING_OK) return status;
    status = streaming_call_v1(bridge, TEXT(STREAMING_METHOD_BRIDGE_DOMAINS),
                               TEXT(""), print_bytes, stdout);
    int closed = streaming_close_v1(bridge);
    return status == STREAMING_OK ? closed : status;
}
```

Add [bindings/rust](bindings/rust) as a Cargo path dependency named
`streaming-sdk`. Use the same environment for `cargo run`. For an application
that ships its own provider, see the [embedded example](examples/rust-embedded).

```rust
use streaming_sdk::{Endpoint, Result, catalog};

fn main() -> Result<()> {
    let mut bridge = Endpoint::open(catalog::DOMAIN_BRIDGE, b"")?;
    let output = bridge.call(catalog::METHOD_BRIDGE_DOMAINS, b"")?;
    println!("{}", String::from_utf8_lossy(&output));
    bridge.close()
}
```

A request such as `bridge.catalog` means open `bridge` and call the local
method `catalog`. Pass a domain name as unquoted UTF-8 to get its exact
[contract table](catalog.md). The bindings generate domain, method,
dynamic prefix and service names from those tables. Use the byte API for
arbitrary data, including embedded zeroes. The contract identifies UTF-8 text,
JSON, binary and mixed formats. See [discovery and callbacks](bridge.md)
and [public constants](constants.md).

## Choose a build

See [client and host builds](../BOUNDARIES.md) for dependency checks and
the difference between embedded playback and direct module access.

| Cargo selection | Linked operations |
| --- | --- |
| `--no-default-features` | Bridge, transport and updates |
| `--no-default-features --features client-api` | Shared operations plus viewer primitives |
| `--no-default-features --features client-values` | Viewer primitives and [read-only client decisions](client.md#read-only-client-decisions) from supplied modes, policies and session snapshots |
| `--no-default-features --features host-api` | Shared operations plus host services, portable plugins, session and worker interfaces |
| `--no-default-features --features host-log-values` | Shared operations plus [severity parsing](logs.md#read-only-severity-parsing) without the host manager or log store |
| `--no-default-features --features base` | Both low-level APIs, equivalent to the previous no-default build |
| Default | Host and viewer plugin management |
| `--no-default-features --features host-console` | Verified web assets and managed seat packages |
| `--no-default-features --features host-protocol-values` | Apollo and remote session metadata, keyboard tables and local SDL conversions without native provider dependencies |
| `--no-default-features --features host-api,host-protocol-values` | Host services and read-only [catalog helpers](libraries.md) without provider dispatch or Steam support |
| `--no-default-features --features host-values` | Public host module metadata, keyboard tables and local SDL conversions |
| `--no-default-features --features host-api,host-values` | Host API with local [pointer](output.md), [controller](devices.md), [schema](display.md) and [framing](codecs.md) conversions |
| `--no-default-features --features host-managers,host-modules` | Host plugin services, packaged providers, device and encoder backends |
| `--no-default-features --features client,client-managers,client-modules` | Playback runtime, viewer manager, player modules, input and USB/IP |
| `--all-features` | Both sets, compositor support and all optional backends for the target |

The [manifest](Cargo.toml) lists independent feature switches. The linked
domain list depends on that selection and the target OS. A method may also
require a specific provider, grant, native device or session phase. Include
the relevant native runtime libraries and review their licenses when
distributing a build. Ship the entire `include/` directory with the C library.
Use [the packaging tool](distribution.md) to stage the library, C headers,
binding sources, contracts and guides in a standalone application SDK.

### Local host conversions

With `host-api,host-values`, the `output`, `devices`, `display` and `codecs`
domains accept supplied values only. Open with `{}` or, for `output`, an
optional `bounds` rectangle. No target selector, callback, retained service,
device or provider is needed. Inspect `bridge.catalog` for the linked methods.
Provider selection, input delivery, capture, module grants and OS operations
in these four domains require `host-modules`. Cargo features are additive,
so check the dependency graph of an embedded worker before distributing
it. The [qualification
example](tests/isolated_client/README.md#local-host-abi-conversions) checks
the linked contracts, imports and unsupported operations on Linux and Windows.

## Operation guides

| Area | Guides |
| --- | --- |
| Discovery and authority | [Bridge](bridge.md), [admission](admission.md), [security](security.md), [sandbox](sandbox.md), [updates](updates.md) |
| Applications | [Launch](application.md), [libraries](libraries.md), [console](console.md), [desktop](desktop.md), [display](display.md), [clipboard](clipboard.md) |
| Streaming | [Session](session.md), [capture](capture.md), [audio](audio.md), [sound providers](sound.md), [encoder](encoder.md), [registry](registry.md), [codecs](codecs.md), [HDR](hdr.md), [scheduling](scheduling.md) |
| Input and devices | [Keymaps](keymap.md), [devices](devices.md), [output](output.md), [USB/IP](usbip.md) |
| Extension services | [Cooperative plugin APIs](cooperative.md), [Hooks](hooks.md), [interfaces](interfaces.md), [protocol](protocol.md), [network](network.md), [state](state.md), [portable plugins](portable.md) |
| Viewer | [Client](client.md), [players](players.md), [timing and presentation](viewer.md), [transport](transport.md), [native providers](native.md), [negotiation](negotiation.md) |
| Management | [Managers](managers.md), [extensions](extensions.md), [broker](broker.md), [packages](packages.md), [repository](repository.md) |
| Observability | [Diagnostics](diagnostics.md), [reporting](reporting.md), [logs](logs.md) |

## Ownership and authority

- Operate and close on the opening OS thread. Keep GUI and SDL work on their
  required threads. Export explicit [shared services](include/streaming_shared.h)
  to open another endpoint on a different thread.
- Implement peer callbacks for concurrent calls. Reply once synchronously.
  Keep each context alive until final release. Finish using each
  [borrowed view](include/streaming_resources.h) before the callback returns.
  Only the trusted owner can pin a native object or a provider table. Pass
  its registered name through the wire protocol.
- Check both the transport status and the operation's documented outcome.
  Preserve decisions, explanations and audit identifiers. Follow each
  endpoint's cleanup protocol and close explicitly to inspect errors.
- The C interface runs in the application process with its authority.
  Isolate guests through the existing signed worker, broker and sandbox.
  Never let a guest choose arbitrary dispatch names, paths, grants or
  native objects. The host determines launch, enforcement and recovery.

## Migration status

New application code can use the common binding in each language. The
[standalone host](../host/examples/standalone), [plugin host](../examples/host-plugins)
and [client](../examples/client) use the embedded C interface from Rust.
Existing Rust implementation crates, native provider contracts and the
[portable plugin ABI](../host/portable/README.md) remain available to existing
hosts and plugin authors. Application calls are generally dispatched by name.
A Rust trait, generic method or closure can map to a configuration, scoped
service or callback, with several declarations sharing one operation.

For declaration mappings, target coverage and reproducible checks, see the
[API inventory](inventory.md) and [native header inventory](native-inventory.md).
The [shared cases](tests/vectors.tsv), [peer scenarios](tests/peers/README.md)
and domain tests exercise real calls. A mapped name alone gives no assurance
about a particular device or a host's permissions.

## Run conformance checks on Linux

```sh
cargo test --locked --all-features
STREAMING_REPAIR_SCENARIO=1 STREAMING_WORKER_SCENARIO=1 \
    STREAMING_LOOPBACK_SCENARIO=1 STREAMING_METHOD_REPORT="$PWD/target/methods.tsv" \
    tools/check-bindings.sh
tools/check-workers.sh
```

Use the full library built above. The launcher also accepts groups such as
`tools/check-bindings.sh c cpp rust python`. The full suite needs CMake, Python,
Rust, Go with cgo, a JDK and Kotlin compiler, .NET 8, Swift and Objective-C.
See the [Linux workflow](../.github/workflows/abi.yml) for GNUstep and native
dependencies. Worker tests launch local processes and use loopback connections.

With all three scenarios enabled, the launcher compares the ordered results
across bindings and checks every contracted method, dynamic prefix and
shared service. `STREAMING_METHOD_REPORT` keeps the optional per-operation
counts. To retain the ordered domain, method and status records, also set
`STREAMING_METHOD_TRANSCRIPTS` to a new directory under an existing parent.
After a full run, compare the ten bindings again from the ABI directory with
`python3 -B tools/check_outcomes.py "$STREAMING_METHOD_TRANSCRIPTS" tests/vectors.tsv c cpp rust jvm python go csharp apple`.
See [what the counts mean](inventory.md#execution-evidence).

The [embedded client utility comparison](tests/isolated_client/README.md)
checks the same program directly and under the platform's User sandbox.
It exercises the offline signed catalog, keyboard and policy data, timing,
packet and native helpers without granting devices, file access or network
operations to the worker.
