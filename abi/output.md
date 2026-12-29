# Host device output

For [local conversions](README.md#local-host-conversions), build with
`--no-default-features --features host-api,host-values`. Open `output`
with `{}` or supply `bounds` for Windows pointer conversion. Call
`phase.ends`, `sample.tilt_axes`, `desktop.event`, `pointer.request`,
`pointer.convert` or `pointer.bundled` with the formats below. Both converters
use bundled code. This domain rejects targets, provider selection, service
exports and delivery, including sending desktop or virtual HID input.

## Native output

Enable `host-modules` for the full domain and open `output` with `{}` for pure conversions. Contact
helpers work on all targets. Pointer and desktop methods require Linux or
Windows. VHF requires Windows. This is the host's output direction. See
[the viewer interface](native.md) for client-side mapping.

## Authority and lifetime

Use one trusted endpoint per desktop or controller worker. For example, open
with `{"target":"seat.2","bounds":[-1920,-1080,0,0]}` and a trusted peer.
The target is a host correlation label of 1–128 ASCII letters, digits or
`._-/`. It grants no access and cannot switch desktops. The peer must check
the actual session, seat, physical key state, viewer grants, controller claims
and release bookkeeping against its own state. Keep the endpoint private.
Never forward arbitrary requests or callbacks from a viewer.

Before loading a provider or performing device I/O, the SDK synchronously
calls `output.authorize` with a request like this one.

```json
{"operation":"desktop.send","target":"seat.2","bounds":[-1920,-1080,0,0],
 "details":{"source":"bundled","event":{"kind":0,"code":65,"down":1,"x":0,"y":0}}}
```

Return exactly `{"allow":true}` to approve this operation once. A missing
target or callback, denial, callback failure or malformed reply fails before
delivery. A grant never transfers between operations. Keep sensitive input
out of logs. Maintain audit correlation and the reason for any denial in
the trusted peer.

Each provider starts bundled. Optionally call `pointer.select`,
`desktop.select` or `vhf.select` with empty input before first use.
Authorization details are `{module,contract}`. Selection uses only the SDK's
operator-pinned releases. It returns `{"source":"selected","warning":null}`
on success, including when no update exists. A failed load pins the bundled
implementation and reports `source` as `fallback` with a warning for the host
to record. With no selection the source remains `bundled`. Empty
`pointer.is_updated` and `vhf.is_updated` report whether their actual provider
is a replacement. None of these methods sends input.

The first conversion, authorized send or VHF candidate pins its respective
route unless already selected. Further selection fails on that route.
Deliver all final releases before closing. The SDK never retries a failed
submission or switches providers after rollback. Closing releases the
providers and any outstanding VHF device on the owner thread.

Use `streaming_share_v1` with `module_pointer`, `module_desktop` or Windows
`module_vhf` to pass the corresponding host update descriptor to
[updates](updates.md) opened with `{}`. These reusable grants retain the
SDK validator independently of this endpoint. They contain no device,
peer, monitor or input authority.

## Pointer plans

`phase.ends` accepts a JSON string from `hover`, `down`, `up`, `move`,
`cancel`, `buttons`, `leave`, `cancel_all` and returns a boolean.
`sample.tilt_axes` maps `{"rotation":90,"tilt":45}` in degrees to
`[-45,0]` or returns null when either angle is absent.

`pointer.request`, `pointer.convert` and `pointer.bundled` accept the same
JSON input. Each line below is a separate example.

```jsonl
{"kind":"mouse","x":10,"y":20}
{"kind":"touch","slot":3,"phase":"down","touching":true,"sample":{"x":100,"y":200,"major":30},"tracking":17,"primary":[100,200]}
{"kind":"pen","slot":0,"phase":"move","touching":true,"sample":{"x":50,"y":60,"pressure":32768,"rotation":90,"tilt":45},"eraser":false,"buttons":2}
```

Coordinates, pressure, major and minor are unsigned 16-bit values. Missing
pressure and contact sizes default to zero. Omit rotation and tilt for the
v1 absent sentinels. Tilt is 0–90 degrees. Slots are unsigned bytes.
The host owns contact order, slot allocation and cancellation. Touch
`tracking` defaults to -2 for unchanged, -1 releases, and nonnegative values
identify contacts. Optional `primary` supplies Linux primary coordinates.
Pen buttons default to zero and eraser to false.

* `pointer.request` returns all fields of the
  [v1 C request](../modules/device-output/pointer_output.h) as JSON.
* `pointer.convert` uses the pinned converter and enforces SDK response
  validation. `pointer.bundled` calls the built-in converter separately
  without pinning or changing the current selection.
* Linux returns an ordered array of `{kind,code,value}` events. Windows
  requires fixed `bounds` in left, top, right-exclusive, bottom-exclusive
  order and returns `kind` and pixel `point`. Touch and pen add numeric
  `pointer` metadata, tool flags, masks and pressure, plus touch rectangles
  and orientation or pen rotation and tilt. No HWND or device handles cross
  this interface. The authorized host owns any final writes.

## Desktop events

`desktop.event` only constructs a [v1 record](../modules/device-output/desktop_input.h).
`desktop.send` accepts the same input and asks for approval with
`{source,event}` before calling the provider. Use `{"kind":"key","code":65,"down":true}`
for virtual keys 1–254, or `kind` of `button` for buttons 1–5. Use
`{"kind":"motion","x":-12,"y":34}` for relative movement or `kind` of
`wheel` for signed horizontal and vertical displacements in 1/120 detents.
Success is JSON null. A zero wheel is idle. The bundled Linux route returns
unsupported for nonempty sends. A partial acceptance is a failure and may
already have affected the desktop. On Windows, `desktop.submit` offers the
same authorization with the bundled provider's raw accepted count. It is
unavailable after explicit desktop selection.

## Windows VHF

* `vhf.candidate` takes a zero-based interface index. Approval sees
  `{index,source}`. The reply contains `opened`, nullable Win32 `error` and
  `skip`. An unopened result without error ends enumeration. On error,
  only `skip:true` allows trying another candidate.
* `vhf.exchange` takes `{function,request,capacity}` for the one retained
  device. Supply a VHF v2 function from 2048 through 2055, 8–64 request
  bytes as a JSON array and 0–64 reply bytes of capacity. The peer sees
  all three fields plus the bound index and must validate the specific
  command and controller ownership. Inspect `{reply,error}` for the written
  byte prefix or a Win32 error. The unused field is null.
* Empty `vhf.close` requests approval for `{index}`, drops the device once
  and returns null. No raw file handles are accepted. See the
  [native provider example](../modules/device-output/examples/vhf_port.rs)
  for the corresponding synchronous C entry points.
