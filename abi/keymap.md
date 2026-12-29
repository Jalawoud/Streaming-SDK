# Keyboard maps, SDL and playback policy

Open `keymap` with `{}` in a build with `client-modules`,
`host-protocol-values`, `host-values` or `host-modules`.
Use one endpoint per calling thread. No peer is required. The application
owns the devices, focus and permission checks, hold timers, delivery and
stops. These methods never inject events or open devices. Resolving a
selection can extract a package or load trusted native code. Inputs and
outputs are JSON unless marked empty or binary.

Each provides `sdl.*`. The `host-protocol-values` feature provides `bundled_keys`
and `keys`. The first reads the compiled table and the second pins the
calling process's signed selection or its bundled fallback. The sandbox
inherits no operator module store. Reading `bridge.constants` leaves the
selection untouched. The `host-values` feature includes these protocol
values and native provider descriptors. The `host-modules` feature includes
both and adds the `host_input` grant. Only `client-modules` exposes `client`,
`bundled_client`, `vk`, `package.*`, `policy.*` and the client grants.
Use `bridge.catalog` to check the linked methods.

Configure [trusted module sources](updates.md) before the first managed
lookup. The SDK pins each selection on first use for the process, so key
releases match key presses. Endpoint close leaves those selections in place.
Verification or loader failures use the SDK fallback and write a diagnostic
to stderr. A successful lookup alone cannot identify the active publisher.
Keep these calls and provider paths inside the trusted application.

For a trusted application updater, export a named capability with
`streaming_share_v1` and open `updates` with `{}` and that capability.
Each carries the SDK descriptor and validator across endpoint close.
Release the capability after the last open. The host uses `host_input`.
The client can use `client_input_policy` and one of `client_input` (portable
map) or `client_input_package` (native package). Both client map contracts
use ID `client.input.devices`. The updater rejects duplicate IDs and mixed host and
client grants. Existing publisher pins and native-code checks still apply.

## Maps and package members

| Method | Input | Result |
| --- | --- | --- |
| `bundled_client`, `client` | Empty | Compiled or active rows of `[SDL scancode, virtual key]` |
| `bundled_keys`, `keys` | Empty | Compiled or active rows of `[virtual key, USB HID usage, Linux evdev code]` |
| `vk` | SDL scancode as u32 | Active virtual key or null |
| `package.provider` | Provider ID string | Verified member's `version`, UTF-8 `path` and byte `size`, or null |
| `package.provider_bytes` | Provider ID string | A binary copy of that member, empty if absent |

The active client lookup uses the signed `client.input.devices` package's map when
present, then the managed map if available, then the compiled map. Missing
entries in a selected map stay unmapped. The host map uses `host.input.devices`.
Package lookup can extract verified library members into the SDK's private
store. IDs are `core.sdl-desktop`, `core.sdl-gamepad` and, on Windows,
`core.xinput`. No caller-supplied path is loaded.

## SDL snapshots

For example, `sdl.model` maps `{"sdl":3,"kind":6}` to `"dualsense"`.
Optional USB `vid` and `pid` default to zero. The version selects SDL2 or
SDL3 type numbering.
The result is one of `unknown`, `xbox_360`, `xbox_one`, `xbox_series`,
`dualshock_3`, `dualshock_4`, `dualsense`, `switch_pro`, `joy_con` or `steam`.

Pass a snapshot such as `{"buttons":1,"axes":[0,0,0,0,0,32767]}` to
`sdl.moonlight`. Bit N denotes SDL logical button N. The six i16 axes
are left X/Y, right X/Y, then left and right triggers. The result contains
GameStream `buttons`, two byte `triggers` and four signed `sticks`.

For the 26-byte binary body of a 0x0c multi-controller packet, call
`sdl.moonlight_body` with this shape.

```json
{"sample":{"buttons":1,"axes":[0,0,0,0,0,32767]},"pad":0,"active_mask":1}
```

Choose a stable slot from 0 through 15. An invalid slot is an input error.
Clearing its bit in the u16 mask produces a neutral disconnect.

## Playback callbacks

Call `policy.prepare` with empty input before feedback starts. Its empty
reply means selection completed, including bundled fallback. The signed
`client.input.policy` library supplies the static, concurrent
[`streaming_input_policy_v1` table](../modules/client/input/input_policy.h).
The SDK retains the library and checks the table header and all seven
callbacks. Only the configured native policy publisher can supply that code.

| Method | Input | Result |
| --- | --- | --- |
| `policy.disconnect` | One controller's raw GameStream buttons (u32) | Boolean request |
| `policy.controller` | Frame below | Signed `x`, `y` and boolean `hold`, `mouse`, `left`, `right`, `stats` |
| `policy.shortcut` | SDL2 keycode (i32) after checking Ctrl+Alt+Shift | ASCII action code as a number or null |
| `policy.button` | `{"which":1,"swap":true}` | GameStream button 1–5 or null |
| `policy.wheel` | `{"value":9,"reverse":false}` | Signed delta |
| `policy.motors` | `{"kind":5,"low":20,"high":40,"duration_ms":200}` | Adjusted `low`, `high`, `duration_ms` |
| `policy.waveform` | Binary little-endian u32 sequence then up to 65535 stereo S16LE frames at 48 kHz | Processed frames only, binary |

A controller frame carries original and face-mapped button masks, left
stick axes, opt-in and current mouse mode. Omit `held_ns` or use null
when no hold is active. The SDK rejects invalid provider motion flags
and uses bundled motion for that sample.

```json
{"buttons":4096,"mapped":4096,"lx":7000,"ly":-7000,
 "enabled":true,"mouse":false,"held_ns":800000000}
```

Motor kinds are 1 for rumble, 2 for trigger motors and 5 for a local pulse.
Strengths and duration are u16. Stops bypass the provider, zeroed channels
stay silent and duration cannot exceed the request or 250 ms. Waveform
input must contain complete stereo frames. The SDK preserves silent PCM
channels and the caller's original bytes.
