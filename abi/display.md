# Host display and capture

For [local conversions](README.md#local-host-conversions), build with
`--no-default-features --features host-api,host-values`. Open `display` with
`{}`, then call `schema` or `capture.schema` with zero input bytes for the
bundled settings definitions. This path accepts no source selection,
diagnostics or process identifier. It never prepares a display or capture.

## Native displays

Enable `host-modules` and open one `display` handle on the owning host thread per display session. This domain wraps the [display engine](../modules/host/display-engine/src/lib.rs) and [Virtual Screen](../modules/host/virtual-screen/src/lib.rs). The application owns consent, session identity and stream policy. Keep this handle and its peer in trusted application code. Never forward plugin or network traffic directly to it.

Opening `{}` changes no display. `schema` returns the management form, `capture.schema` the source form and `capture.driver` the Linux driver declaration. `capture.source` reads the validated Linux selection, frozen at open. The default is `{"card":null,"connector":1}`. To use a saved SDK snapshot and enable both optional callback types, open with

```json
{"source":{"revision":8,"values":{"card":2,"connector":3}},"watch_cancel":true,"diagnostics":true}
```

The card setting is −1 for the authorized card or 0–1048575 for a specific card. Connector numbers start at 1. Use a new handle to change this selection. Windows and macOS have their own selectors below.

## Host callbacks and cleanup

- `display.authorize` receives `{"method":"prepare","source":{"card":2,"connector":3},"request":{"width":1920,"height":1080,"refresh_millihz":60000,"manage":false,"exclusive":false,"hdr":false}}` or the corresponding resource and normalized request for each operation. An empty request typically appears as null. Return exactly `true` only after checking the current user grant for that target and operation. Any other reply or callback failure denies the request. Check process ownership and catalog identities for placement, and explicitly approve any temporary mode, exclusive layout, HDR or driver operation. This check supplements the OS and SDK checks.
- With `watch_cancel`, return exactly `false` to `display.cancelled` while startup may continue. Other replies request cancellation. Preparation checks before and after acquiring resources. SDK cancellable workers also check during startup. On macOS startup a helper can poll on another thread.
- With `diagnostics`, `display.diagnostic` receives `{"module":...,"record":...}` with the SDK diagnostic. Reply with zero bytes. Default logging goes to stderr. Keep callbacks thread-safe and bounded. An in-flight callback retains the peer until it returns. Keep the runtime alive until the peer is released. Worker diagnostics that start after handle close go to stderr. A dropped diagnostic does not erase a returned SDK decision.
- `retire` stops any watcher and capture provider before releasing the display. Close also releases ownership. Cleanup needs no new permission. On revocation call `retire` immediately. The SDK performs rollback and restoration. A successful return can mean a worker still holds its reservation pending verified release. Treat failed operations as local failures for the host to assess.

Use zero input bytes unless a payload is specified. Only operations for the compiled platform are available.

## Linux

Send `{"width":1920,"height":1080,"refresh_millihz":60000,"manage":false,"exclusive":false}` to `prepare` for an existing output. With `manage:true` the SDK attempts to lease the selected connector and request SDR. `exclusive:true` permits disabling and restoring other monitors. For `prepare_hdr` also supply `hdr` as true, false or null for no preference. For `prepare_monitor` omit `manage` and `exclusive`. It requires an owned extension and preserves peer displays.

Each preparation and `status` return the SDK `decision`, `route` (`owned` or `existing`), `owned_extension`, `owns_sdr`, `is_wayland`, `used_refresh_fallback` and `used_layout_fallback`. Inspect the decision for fallback reasons and effects. An existing route can be an intentional selection or an explained fallback. It gives no assurance of capture access. `monitor_ready` verifies an owned private extension. `request_sdr_repair` signals an owned SDR worker asynchronously. Inspect actual frames to verify color.

For KWin placement, call `placement.begin` before launch. It uses the retained session and mode, or a standalone watcher on the configured connector when there is no session. The authorization request includes `prepared`. Use `placement.begin_before` with an unsigned millisecond budget to constrain setup on a prepared session. Then

1. For descendant tracking, call `placement.group_identity` with a session-owned group leader PID. Retain the returned pair of group ID and start ticks.
2. Call `placement.arm` immediately before spawning. After spawning call `placement.watch` once with e.g. `{"pid":4201,"track_descendants":true,"group":[4200,712035],"steam_id":null}`. A Steam ID must be a catalog-owned numeric string. The SDK checks process generations and observes new windows. A successful submission does not confirm movement.
3. Call `placement.stop` to discard the watcher. A denied or failed arm or watcher handoff retires it. Begin again to retry.

### Linux service entry point

The dedicated [Virtual Screen service](../modules/host/virtual-screen/src/bin/streaming-host-virtual-screen-capture.rs)
can open `{"process":"capture_broker"}` in its own process. Only metadata and
`capture.serve` are available on this handle. Bind the connected service socket
as `capture.socket` of kind `virtual-screen.socket` and the stop signal descriptor
as `capture.stop` of kind `virtual-screen.stop`. Use `streaming_bind_v1` with
address equal to the descriptor plus one and length zero. Keep both open
until the SDK releases the registrations.

Call `capture.serve` with zero input bytes. The host checks `display.authorize`
with source `"service_manager"` and a null request. The call uses duplicates
of both descriptors and blocks until the broker exits. The existing broker
still checks the process privileges, socket and peer credentials, grants
and output lease. Applications connecting to the broker use `capture.open`.

## Capture delivery

Linux `capture.open` opens the separately authorized Virtual Screen broker for the pinned source. If using this handle to prepare the display, prepare it first. macOS uses `macos.open`. On either platform `capture.next` requests authorization before polling and checks `capture.deliver` again before exposing a frame. It returns `{"ready":false,"decision":{"disposition":"Fulfilled"}}` on a normal idle poll. Inspect changed decisions even when idle.

For a ready frame, `display.frame` receives an [encoder frame packet](encoder.md) with a metadata line and optional gamma sidecar. Reply with zero bytes. On Linux the synchronous callback borrows `plane0` through `plane3` of kind `dmabuf.fd` and optional matching `fence0` through `fence3` of kind `sync.fd`. Descriptor view addresses equal the descriptor plus one. Honor acquire fences, color and layout. macOS lends `texture` of kind `cv.pixel_buffer`. Never close or retain borrowed handles. Complete any reads before returning. Callback failure, invalid SDK dispositions and lost authorization retire capture. `capture.close` releases just the provider, so capture can reopen independently.

## Windows

`windows.outputs` enumerates physical desktop outputs. `windows.bindings` pairs each `output` with its `monitor_interface`. Use both identifiers in `windows.prepare` to verify the selection. The optional monitor interface pins a name that can otherwise be reassigned. Require an explicit decision about temporary modes.

```json
{"device_name":"\\\\.\\DISPLAY1","monitor_interface":"<verified interface>","mode":{"width":1920,"height":1080,"refresh_millihz":60000},"allow_temporary_mode":false}
```

`windows.driver.supports_owned_leases` returns a boolean. `windows.driver.inspect` preserves inspection failures. `windows.remote.active` identifies a remote desktop session. For `windows.virtual.prepare` select `"create"`, `"create_isolated"` or `{"borrow":{"monitor_interface":"<verified interface>"}}`. The SDK selects the Windows seat. Authorize remote layout changes only for that seat. Optional `identity` names a stable owned monitor. Optional `layout` supplies remote scale, quarter turns and HDR preservation.

```json
{"selection":"create","mode":{"width":1920,"height":1080,"refresh_millihz":60000},"hdr":false,"identity":{"display_id":11,"name":"Desk"},"layout":{"scale":100,"quarter_turns":0,"preserve_hdr":true}}
```

Preparation and `status` return the verified device and mode, any fallback and the SDK decision. Virtual sessions also report ownership, interface, HDR acceptance and live confirmation. Capture must still verify the actual frames. For a remote diagnostic, `windows.remote.snapshot` privately pins the current WTS source. `windows.remote.matches` compares a fresh observation. The private baseline survives `retire` so the host can check restoration. A new snapshot or handle close discards it. `windows.remote.prepare_hdr` takes just the mode object and rechecks the pinned source before preparation. This SDK diagnostic returns no decision, so its status carries null.

Two dedicated Windows process roles accept only their own native entry point and metadata calls. Use `{"process":"display_service"}` with `windows.service.run` only in the installed service process under the Service Control Manager. Use `{"process":"remote_hdr"}` with `windows.remote.activate_hdr` only in a fresh HDR helper with the SDK parent's inherited binding on stdin. Both require explicit trusted authorization and zero input bytes. They use the current process privileges.

## macOS

The app obtains Screen Recording consent. `macos.access` checks the existing grant without prompting. `macos.outputs` returns active display IDs and dimensions. Supply a display ID to `macos.select`, or null for the main display. The SDK retains the selected hardware identity. `macos.input` returns the encoder frame kind. `macos.clock_ns` reads the host presentation clock, with zero for unavailable. Use `macos.open` with e.g. `{"width":1920,"height":1080,"fps":60}`. The SDK verifies the pinned output again and scales to even NV12 dimensions from 2 through 8192 without changing the desktop mode. Reopen only while consent remains valid. `retire` also releases the selection.
