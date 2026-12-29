# Client and host builds

Choose features on `streaming-abi`, the implementation behind every language
binding. Cargo combines features across dependencies. Set
`default-features = false` on **each** dependency on this crate for a
single-role application. Check the final executable's graph after linking.

| Application | Features with `--no-default-features` |
| --- | --- |
| Transport or signed updates only | None |
| Viewer hooks and timing | `client-api` |
| Viewer hooks, timing and local playback decisions | `client-values` |
| Client with its own playback loop | `client-managers,client-modules` |
| SDK playback and client plugin management | `client,client-managers` |
| Host services and worker interfaces | `host-api` |
| Local severity parsing without log storage | `host-log-values` |
| Host protocol metadata and keyboard tables without device backends | `host-protocol-values` |
| Host module metadata and keyboard tables | `host-values` |
| Host API and local device, display and codec conversions | `host-api,host-values` |
| Host plugin management with its own device backends | `host-managers` |
| Host plugin management and SDK backends | `host-managers,host-modules` |
| Low-level client and host APIs together | `base` |

The `client-values` feature compiles the [read-only player model](abi/client.md#read-only-client-decisions)
without the native player, decoder stack or plugin manager. The `client`
feature always selects the full playback path and can run playback with
its own internal modules. Enable
`client-modules` to call the standalone player and keymap operations directly.
`host-console` can also be enabled independently. The default build includes
both plugin managers. Use `--all-features` for the full SDK on the target.

`host-protocol-values` exposes Apollo and remote session metadata through
`bridge.constants`, plus [host keyboard snapshots and SDL conversions](abi/keymap.md).
Combine it with `host-api` for the [read-only catalog projections](abi/libraries.md).
Dispatch, Steam policy and provider callbacks require `host-modules`.
Use it in workers that have no access to a desktop. The `host-values`
superset adds descriptors from the original native provider crates, which
can link platform libraries. Its encoder update descriptor follows the same
platform and FFmpeg build checks as the full host. Neither selection by
itself registers provider domains or the `host_input` update grant.
Combining `host-api` and `host-values` adds [local conversions](abi/README.md#local-host-conversions)
in four domains. Their native operations, callbacks and service exports
remain behind `host-modules`. The [isolated utility test](abi/tests/isolated_client/README.md)
exercises the reduced build against the same contract tables.

## Application runtimes

The [client runtime](runtime/README.md) owns playback. The
[host runtime](host-runtime/README.md) owns the service lifecycle, pairing,
stream negotiation and media sessions. Each has its own Cargo workspace.
A Rust host executable calls `streaming_host_runtime::Application::run` and
supplies its identity, console assets, service unit and update policy.
The runtime consumes the host side of the ABI. Enabling a host ABI feature
alone leaves service startup under the caller's control.

On Linux and Windows both runtimes expose [explicit isolated groups](groups/README.md). The common broker depends on the minimal sandbox and permission crates. A separately installed adapter loads only reviewed libraries. Neither runtime needs the other application's media stack to run these peers.

## What belongs where

| Area | Client | Host | Shared |
| --- | --- | --- | --- |
| Input | SDL scancodes to virtual keys, signed device packages, playback shortcuts and feedback | Virtual keys to HID and evdev, device injection and virtual controllers | SDL controller samples, model recognition and packet conversion |
| Media | Decoder, rendering, filters, timing, HUD and audio output | Capture, display, encoder, audio capture and scheduling | Stream negotiation, packet formats and controller messages |
| Devices | Redirection preferences and local input | Desktop clipboard and device output | USB/IP framing over application-owned streams |
| Extensions | Client plugin manager, launcher and player | Host plugin manager, services, reporting, portable host adapter and sessions | Provider declarations, launch data, permission checks and supervised worker contracts |
| Distribution | Viewer assets and client module grants | Host module grants, console and seats | Signature verification, selection and rollback |

Use separate crates for implementations with distinct dependencies. The
redirection crate already selects its implementations with `client` and
`host` features. USB/IP import and export describe the direction of a
device transfer. Either application can be on either end of that transfer.

The shared [worker supervisor](host/sandbox) and [permission mediator](host/security)
use lifecycle, logging, interface and privilege types from `streaming-host-sdk`.
A client with sandboxed plugins therefore still sees that provider crate in
its Cargo tree. Its host-only route, callback and session policies are disabled
in `streaming-security`. The client and host provider SDKs expose the same
[launch and plugin declarations](host/shared) from one source.

## Check a build

Use [`bridge.domains` and `bridge.catalog`](abi/bridge.md) to query the loaded
library. The generated binding names cover the combined SDK. A client-only
keymap advertises `vk`, a host-only keymap advertises `keys`, and either
advertises `sdl.model`. The manager catalog follows the same role selection.
Release IDs and signed contracts are unchanged by this split.

From the SDK root, run the dependency check on all Cargo targets, optionally
including application workspaces. It examines normal and build dependencies.
Tests and the offline map exporter may intentionally use both implementations.

```sh
python3 scripts/check-boundaries.py
python3 scripts/check-boundaries.py --client ../my-player --host ../my-server
cargo test --locked --manifest-path abi/Cargo.toml --no-default-features --features client-managers,client-modules
cargo test --locked --manifest-path abi/Cargo.toml --no-default-features --features host-managers,host-modules
```
