# Input devices

For [local conversions](README.md#local-host-conversions), build with
`--no-default-features --features host-api,host-values` and open `devices`
with `{}`. Available methods are `decode`, `profile.from_family`,
`profile.from_sdl`, `snapshot.updated`, `snapshot.hat`, `snapshot.buttons`,
`report.descriptor` and `report.accepts_sensor_command`. These operate on
caller data and bundled tables. No report, pad, provider or OS device can
be opened through this version of the domain.

## Native devices

Open `devices` with `{}` in a build with `host-modules`. Keep one endpoint
per authenticated member on its input thread. The same endpoint can own a
report, one standalone virtual gamepad, one provider and one Linux uinput
device. See the [method catalog](contracts/devices.tsv) for input and reply
kinds. Send zero bytes for an empty argument.

## Host authorization

The embedding host owns identity, device grants, focus, session lifetime
and waveform negotiation. Bind them to its trusted peer at open. Never
expose this endpoint or callback to a guest. Recheck grants after any event
transformation. Close the affected provider, pad or uinput device on
revocation or disconnect, and discard any parked player with `player.release`.

Before opening a provider, virtual pad or uinput device and before input,
transfer, feedback or PCM operations, the peer receives `devices.authorize`.
It must approve the exact operation synchronously. For example, a query
for a standalone pad and the corresponding approval look like this.

```json
{"operation":"pad.apply","target":"1-pad","request":{"GamepadButton":{"pad":0,"usage":1,"pressed":true}}}
```

```json
{"operation":"pad.apply","allow":true}
```

The open request contains the parsed configuration. Its target is
`input`, the standalone bus ID or `linux.uinput`. Subsequent targets are
the provider configuration, the pad or writer bus ID, or the uinput
specification. PCM open targets a slot, PCM write supplies a byte count,
and parking targets the player configuration. A missing peer, malformed
reply, wrong operation or denial prevents dispatch. Return a callback
error with a log-safe explanation for an explicit denial. Keep authorization
requests private because they may contain keyboard input. Cleanup always
remains available. Explicit close reports cleanup errors. Dropping the
endpoint makes a final best effort.

## Offline conversions

- `decode` takes `{"kind":7,"data":[0,2,255,255]}`. The result is
  `{"packet":"event","event":{"PointerMove":{"dx":2,"dy":-1}}}` or a
  `packet` of `ignored`, `unsupported` or `invalid`. Decoding performs no
  delivery or authorization. Event and feedback shapes match the
  [SDK stream types](../host/src/stream.rs). Controller slots are 0–15.
  Bit 31 of a touch contact selects the second surface on a two-pad device.
- `snapshot.updated` takes `{"snapshot":{},"event":{"GamepadAxis":{"pad":0,"usage":48,"value":32}}}`.
  Snapshot fields `buttons,lt,rt,x,y,rx,ry` default to zero. A non-state
  event returns JSON null. `snapshot.hat` consumes just the snapshot.
- `report.open` takes `{"pad":0,"address":[1,2,3,4,5,6]}`. Optional
  `capabilities` uses six booleans named `rumble`, `touchpad`,
  `accelerometer`, `gyroscope`, `rgb` and `pcm_haptics`. Omitting the
  entire object disables them. Use `report.apply` for events in this slot,
  `report.input` for each interrupt read and `report.output` for raw USB
  output. Unknown or short output gives an empty effects array. On removal,
  call `report.close` to discard contacts and counters.
- `profile.from_family` accepts an SDK family such as `"PlayStation"`.
  `profile.from_sdl` uses the [keymap](keymap.md) model names.
  The six profiles are `XboxOne`, `XboxSeries`, `DualShock4`, `DualSense`,
  `SwitchPro` and `Steam`.

## Standalone virtual gamepad

`pad.open` adds a `bus_id` such as `"1-pad"` and an optional `profile` to
the report configuration. The default is DualSense. Supply already
negotiated capabilities. Send events with `pad.apply` or SDL
`{"buttons":0,"axes":[0,0,0,0,0,0]}` with `pad.apply_sdl`. Route the
application's USB/IP device callbacks to `pad.info` and `pad.transfer`.
A transfer such as `{"endpoint":1,"input":true,"length":64}` returns
`{status,actual,data}`, including the signed USB status. OUT requests
require `data` with exactly `length` bytes. Optional `setup` is eight bytes
and `interval` is a u32. Drain `pad.feedback` regularly. `pad.reads`
counts interrupt reads and cannot confirm game recognition. Close the
export and call `pad.close` on removal.

## Session provider

`provider.open` takes a tagged configuration. Send an SDK event to
`provider.apply` and poll `provider.feedback` with empty input. Both return
`{ok,result,decision}`. Inspect `ok` even on C success. The result is null
for apply and failures, or a feedback array for a successful poll. Empty
feedback means idle. A changed decision carries the SDK explanation,
including the action and any audit ID. Best-effort `devices.diagnostic`
receives structured SDK records, sometimes on a worker thread. A dropped
diagnostic does not erase the reply. Call `provider.close` once finished.

### Application USB/IP receiver

Use `{"source":"usbip","audio":"application","profile":"DualSense"}`.
Omit `profile` for automatic selection per slot. The SDK generates a
fresh bus ID on attachment. The host controls transport and performs
these callbacks.

- `devices.attach` receives a USB/IP descriptor. Check the authorized
  receiver and return JSON true only after accepting ownership. Queue
  transfers after returning from this call. Reentry is unavailable.
- `devices.finished` takes a JSON bus ID and returns a boolean. Failure
  counts as a stopped receiver. `devices.close` takes the same ID and
  returns empty bytes after retiring the attachment.
- `provider.transfer` accepts `{"bus_id":"…","transfer":{"endpoint":1,"input":true,"length":64}}`.
  Before the first read the SDK reports a queued state. A retired bus
  cannot address the replacement.
- Set `desktop_callback:true` to forward other input to
  `devices.desktop.apply` with an SDK event and poll
  `devices.desktop.feedback` with empty input. Return `{ok,result,decision}`
  with a valid SDK disposition. A fulfilled apply reply is
  `{"ok":true,"result":null,"decision":{"disposition":"Fulfilled"}}`.
  Return empty bytes from `devices.desktop.cleanup`. Without a desktop
  callback the provider explains skipped desktop events.

Audio defaults to `off`. After negotiation, choose `composite` for USB
audio or `application` for a separate writer. Either also requires a
PCM-capable DualSense slot. In application mode call `pcm.open` with
`{"pad":0}` after arrival. Prefix each `pcm.write` with the returned
descriptor's `bus_id` in UTF-8 and a single LF. Append complete
interleaved four-channel S16LE frames at 48 kHz. Every 240 frames
produce a rear-channel haptics block. Alternatively, open with
`"usb":true` and use `pcm.transfer` with the same envelope as
`provider.transfer`. The two modes are exclusive. Pass the JSON bus ID
to `pcm.close`. Removal or cleanup invalidates the old writer.

### Linux

`{"source":"linux","gamepad":"xbox_one","player_one":{"family":"Xbox"}}`
opens the SDK keyboard and pointer with a persistent first controller.
Omit `player_one` for ordinary slots. The optional `gamepad` follows SDK
GamepadMode and defaults to `inherit`. Set `pcm_negotiated` only after
negotiation. `player.park` neutralizes the controller and retires the
route. Close the old provider, then reopen on this endpoint with the same
family and `"resume":true` inside `player_one`. Discard a parked
controller with `player.release`.

For an independent low-level device, `uinput.open` takes a name, keys
and a layout, for example
`{"name":"Seat pointer","keys":[272],"layout":{"kind":"basic","relative":[0,1]}}`.
Other layouts are `{"kind":"digitizer","axes":[[0,0,65535]],"direct":true}`
and `{"kind":"gamepad","axes":[[0,-32768,32767]],"identity":[1,2,3],"force_feedback":false}`.
Send `{code,pressed}` for keys and `{code,value}` for motion, then
`uinput.sync`. Only declared controls are accepted. `uinput.release`
takes an array of held codes or null for all. `uinput.destroy` attempts
release and destruction even after grants expire.

### Windows and macOS

Use `{"source":"desktop","member":"seat-2"}` with a distinct stable ID.
Share `desktop` using `streaming_share_v1` and open other endpoints with
that capability to share held-control ownership for one desktop. Each
endpoint needs its own trusted peer and approval. The shared registry
does not keep a member attached. On macOS `provider.desktop_available`
checks Accessibility without prompting. For absolute position authorize
the pinned `display_id` and normalized `x,y` in `provider.position`.
Use source `macusbip` with `member` for a bundled MacUSBIP desktop and
controller receiver. Optional `profile` and `xbox_route` (`Sdl` or
`GameController`) select the HID route. macOS supports `audio:"native"`
or `"application"` after negotiation, with `"off"` as the default.

Use `{"source":"macusbip_callback"}` for the same bundled controller
receiver with application-owned desktop input. This source accepts the same
profile, Xbox and audio options. It forwards desktop events, feedback and
cleanup through the [desktop callbacks](#application-usbip-receiver). It
does not accept `member`, attach to Quartz or permit `provider.position`.
