# SDK names and migration

Choose a package by what the application needs. Every application supplies its
own display name, storage identity and update sources. Keep the same storage
identity across upgrades to retain pairing profiles and settings.

| Purpose | Cargo package | Manifest directory |
| --- | --- | --- |
| Application ABI | `streaming-abi` | [abi](abi) |
| Rust application binding | `streaming-sdk` | [abi/bindings/rust](abi/bindings/rust) |
| Client provider SDK | `streaming-client-sdk` | [client](client) |
| Client playback runtime | `streaming-client-runtime` | [runtime](runtime) |
| Client plugin manager | `streaming-client-plugins` | [plugins](plugins) |
| Host service runtime | `streaming-host-runtime` | [host-runtime](host-runtime) |
| Host provider SDK | `streaming-host-sdk` | [host](host) |
| Host plugin manager | `streaming-host-plugins` | [host-plugins](host-plugins) |
| Client keyboard, device packages and playback policy | `streaming-client-input` | [modules/client/input](modules/client/input) |
| Host keyboard mapping | `streaming-host-input` | [modules/host/input](modules/host/input) |
| SDL controller snapshots and report conversion | `streaming-input` | [modules/input](modules/input) |
| Portable plugin bridge | `streaming-portable` | [host/portable](host/portable) |

Role-specific crates use `streaming-client-*` or `streaming-host-*`. Shared
crates use `streaming-*`, including `streaming-compat`, `streaming-input`,
`streaming-security` and `streaming-updates`. Rust imports use underscores.
Use `client-managers` and `client-modules` for the corresponding client ABI
features. See [feature selection](modules/README.md#use-in-a-fork).

## Migrating input and ABI builds

Replace the old `streaming-input` feature `updates` with a dependency on
`streaming-client-input` or `streaming-host-input`. Both include signed map
selection. The Rust import paths and `bridge.constants` prefixes now use
`streaming_client_input` and `streaming_host_input` respectively.
`streaming_input::sdl` stays shared. The playback policy header is now
[`modules/client/input/input_policy.h`](modules/client/input/input_policy.h).

For the former `streaming-abi --no-default-features` surface, add
`--features base`. See [role selection](BOUNDARIES.md) to build just one side.
Default and all-feature builds still support both roles.

## Modules and providers

A release ID names an independently updated capability and takes the form
`role.area.function`. A provider ID names an implementation selected for a slot.
For example, the `client.video.pacing` release supplies the `core.vrr` provider
under the `video-pacing/1` contract. Retain provider IDs in manifests, settings
and permission records. Use release IDs in update channels and module commands.

| Previous release ID | Current release ID |
| --- | --- |
| `client.audio` | `client.audio.output` |
| `client.redirection` | `client.device.redirection` |
| `client.input` | `client.input.devices` |
| `client.input-policy` | `client.input.policy` |
| `client.launcher-input` | `client.launcher.input` |
| `core.launcher-ui` | `client.launcher.ui` |
| `core.host-provider.gamestream` | `client.network.discovery` |
| `client.transport` | `client.network.transport` |
| `core.session-provider.gamestream` | `client.session.control` |
| `client.decode` | `client.video.decoder` |
| `core.grayscale` | `client.video.filter` |
| `client.hud` | `client.video.hud` |
| `client.vrr` | `client.video.pacing` |
| `client.render` | `client.video.renderer` |
| `client.frame-repair` | `client.video.repair` |
| `host.audio` | `host.audio.capture` |
| `host.redirection` | `host.device.redirection` |
| `host.vhf` | `host.input.controller` |
| `host.desktop-input` | `host.input.desktop` |
| `host.input` | `host.input.devices` |
| `host.pointer` | `host.input.pointer` |
| `host.steam` | `host.library.steam` |
| `host.ui` | `host.management.console` |
| `host.apollo` | `host.protocol.apollo` |
| `host.remote-sessions` | `host.session.remote` |
| `host.multiuser` | `host.session.seats` |
| `host.capture` | `host.video.capture` |
| `host.display` | `host.video.display` |
| `host.encode` | `host.video.encoder` |

The FFmpeg contracts are `ffmpeg-decoder/1` and `ffmpeg-encoder/1`.
Rebuild and sign releases for the new coordinates with the publisher's own
keys. Update the application's channel list or local pins. An old signed
manifest cannot be relabeled. Keep old releases available to older clients.
Run `modules list` on each build to see the modules available for its platform,
features and installed providers.

## Host diagnostics

Installing the host application sets the core log source and network audit
origin to `<id>-core` using the validated application ID. For example, an
application with ID `example` writes `plugin="example-core"`. Changing the
host's display name does not change that ID. SDK callers that have not
installed a product use `host.runtime.core`.

Other [built-in owners](host-plugins/src/logging.rs) keep stable IDs such as
`host.runtime.service`, `host.runtime.clients`, `host.session.control`,
`host.video.capture`, `host.video.display` and `host.video.encoder`.
Keep the same ID in diagnostics, log filters and links.
Portable session and media adapters append their instance number. Independently
registered providers keep their own IDs.

Applications choose their storage identity. The client uses the ID passed to
`Application::new(name, id)`. The host uses `Application.state_folder` for
state and `Application.id` for its temporary scheduled launch channels.
The separate [Windows seat helper](host-runtime/crates/multiuser/README.md)
takes the project's Windows folder name through `run_seat_for`. It writes
`%LOCALAPPDATA%\<project>\isolated-desktop.log` as the player. The original
`run_seat()` entry point defaults to `streaming-host`. The installed managed-seat/1
helpers and display broker retain their deployed filenames and IPC names.

Filters match the recorded ID exactly. Older records keep the ID they were
written with. Changing a diagnostic source does not rename a storage owner,
a signed package or a caller in a worker protocol.

## Source and binary compatibility

- Use `Streaming*` types, `STREAMING_*` macros and `streaming_*` entry points
  from [the client headers](client/include). The media factory is
  `streaming_get_media_v1`. The portable bridge uses `streaming_portable.h`,
  `streaming_portable.hpp` and `streaming_plugin_v1`. Rebuild providers that
  export older factory names. Isolated media and pacing workers also
  accept the original v1 factory spellings for compatible packages.
  Timing continuations use the worker's private stock clock. This does
  not change public headers or in-process lookup. Filter workers must
  send the `STFILT01` handshake.
- Import `org.streaming.sdk` for the JVM application binding and
  `org.streaming.portable.sdk` for portable plugins. The portable Swift package
  uses `StreamingPortable` and `CStreamingPortable`. The launcher QML module
  is `Streaming.Ui`.
- Update startup scripts to use the SDK's `STREAMING_*` environment variables.
  Preserve application-specific settings in the embedding application.
- Build new client data modules as `.stream` with the `streaming-module/1`
  header. Use `module.stream` for installed files and `<digest>.stream` for release
  assets. Keep signed bytes and publisher identities intact.
- Rebuild and sign workers that declare renamed interfaces. Review their
  grants. The SDK does not transfer approval to a new interface or publisher.
- For optional phone pairing, advertise `PairingQRVersion` (1), `PairingQRPort`
  and `PairingQRCert` together. Both peers use `Streaming-QR-v1` for the QR
  commitment. Only a phone approval returns `PairingQRApproved` (1). Peers
  without a matching offer can still pair by PIN.

Existing protocol tokens, signed metadata, driver identifiers, protected storage
owners and application-specific packaging adapters retain the names required by
their counterparts. An application adopting the SDK can choose its own
identity without changing those compatibility values.

Run `python3 scripts/check-names.py` to check the public names. With sibling
application checkouts, add `--app ../Tsuki --app ../Amaterasu` to check their
update manifests against the [release builder](modules/release/build.py).
