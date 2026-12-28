# Standalone player modules

Enable `client-modules` and open `players` with `{}`. One endpoint can own
one HUD, decoder and launcher input session. Run everything on its opening
thread, using the launcher's GUI thread for gamepad input. Close the relevant
session before reopening it. Endpoint close also releases active sessions.

## Trust and updates

The application peer receives `players.authorize` with JSON fields `id`,
`contract`, `target`, `operation` and `request`. Reply with JSON `true` only
for an approved operation. `decoder.updated`, `decoder.open` and `launcher.open`
include the parsed request with defaults. For `hud.open`, the request is
the six packed layout bytes and authorization is needed only when the
default layout can load an update. Denial, callback failure or a missing
required peer stops the operation. Keep this authority with the application.
In particular, check the exact device and mode in `decoder.open`.

Executable selections use the [signed module store](../modules/README.md).
Trust only publishers authorized to run native code with the player's
privileges. No method accepts a provider library path. The application can
export these grants with `streaming_share_v1` and pass them to an
[updates](updates.md) endpoint opened with `{}` and the client role.

| Export | Module |
| --- | --- |
| `client_hud` | `client.video.hud` |
| `client_launcher_input` | `client.launcher.input` |
| `client_redirection` | `client.device.redirection` |
| `client_decode` | `client.video.decoder` on nonmodular Linux |

The grants retain the built-in descriptor and validator independently of
the player handle. They convey no device, clipboard or session permissions.

## HUD

Call `hud.open` with JSON `null` for the default or a
[stats-layout/1](../runtime/presentation-timing.md) document.
Read `layout` as six packed renderer bytes. The `source` is `custom`
for a non-default user layout, `selected` for an installed presentation,
or `bundled` if no usable update exists.

Pass a completed sample to `hud.format`. Only dimensions, fps and codec
are required. This example supplies live counters and compact fields.

```json
{"width":1280,"height":720,"fps":60,"codec":"H.264",
 "stats":{"duration_us":1000000,"live":1,"received":60,"rendered":58,"received_mbps":9.5},
 "policy":"VRR","latency":"Submit estimate"}
```

Counter names match [StreamingStreamStats](../modules/client/stream_stats.h).
Missing counters default to zero. Supply up to 16 nonempty, single-line
`rows` of at most 255 UTF-8 bytes each, or omit them for the SDK's usual
text. Optional `combine_drops` combines network and pacing drops in that
text. The byte limits for `codec`, `policy` and `latency` are 128, 447
and 127 respectively. Embedded NULs are invalid.

The result includes `rows`, `policy`, `latency` and text `source`.
The [C formatter](../modules/client/hud_provider.h) sees borrowed data
only during the call. A rejected or malformed edit returns the complete
original text with `source` equal to `formatter_rejected` for the rest
of this session. The validated layout stays in effect. Call `hud.close`
with empty input to release the library.

## Decoder

Call `decoder.updated` with `{}`. A true reply means the signed
[ffmpeg-decoder/1](../modules/decode/src/lib.rs) table is available. On false
or a selection failure, the application should use its bundled decoder.
The modular launcher keeps ownership of its private decoder. The integrated
player's Linux FFmpeg choice and linked PyroWave route remain unchanged.

`decoder.clock` with empty input returns monotonic microseconds. With
the `client` feature it uses the runtime frame clock. Otherwise the ABI
supplies a process-local epoch. A trusted application can instead pass
`{"clock":"local"}` to `decoder.updated` after registering `local` under
kind `decoder.clock` in [streaming_bind_v1](include/streaming_resources.h).
The registration spans exactly one immutable, aligned C function pointer
of type `uint64_t (*)(void)`. Register the address of the pointer variable.
The callback must work on any thread until process exit. Once selected,
the library and clock owner remain pinned for the process. All consumers
sharing the SDK instance must use the same clock and module. Restart to
change either one.

1. Call `decoder.open` with e.g. `{"format":1,"width":1280,"height":720}`.
   Optional `system_hardware` or an absolute Linux `vaapi_path` requests
   hardware decoding. The format is a single [profile bit](../runtime/src/video/profile.rs).
   Dimensions must be 1–8192 with at most 3840 × 2160 total pixels.
   The reply gives the negotiated planar `frame_bytes`.
2. Send `decoder.send` an object on one line, LF, then the coded access
   unit (1 byte to 64 MiB). For example, the header can be
   `{"meta":{"tags":[77,1234,1,0],"receive_us":3000}}`.
   [Frame metadata](../client/include/frame_timing.h) defaults to zero.
   PyroWave may also supply `packets` with `size` and `flags` and a
   `critical_packets` prefix count. At most 4096 entries must exactly
   cover the unit. Receive or reset before sending another PyroWave unit.
3. Call `decoder.receive` with empty input until no bytes return. A picture
   is a JSON line containing `status` equal to `frame` and `meta`, then
   LF and exactly `frame_bytes` of Y, Cb, Cr. A mapped PyroWave skip
   returns `status` equal to `skipped`, `meta` and `reason`, then LF and
   no pixels. Short output and other native failures return errors.
   Empty means the decoder has no frame available now. The
   `ffmpeg-decoder/1` table has no end-of-file drain operation, so a clip
   with reordered pictures may retain its last frames.
4. With empty input, `decoder.counts` reads acquired and released surfaces,
   `decoder.failure` copies the provider's last error or returns null,
   `decoder.reset` discards pending data and `decoder.close` releases the
   decoder through the same table that created it.

## Launcher input

Call `launcher.open` with `{}` for a signed selection, or
`{"bundled":"pads"}` for a fallback. Register `pads` under kind
`launcher.input` as an immutable, aligned
[StreamingLauncherInputV1](../client/qt/launcher_input.h) table covering
its declared size. Keep code and table alive through final owner release.
Set `selected` to false to use only that table. The reply has `source`
and a nullable `reason`. Opening fails if neither provider can start.

* `launcher.poll` takes empty input and returns `samples`, `source` and
  `reason`. Each sample has numeric `id`, `family` and `buttons`. A failed
  or malformed report discards the entire tick. A failed selection closes
  before switching to the bundled table. Without a usable fallback the
  call fails and the session closes. Clear held buttons on an empty tick
  or error.
* `launcher.action` takes e.g. `{"family":3,"pressed":1}`. Supply only
  newly pressed bits. The result has one `action` bit or zero and a
  `fallback` flag for an invalid mapping. The launcher owns focus, held
  button suppression and key delivery.
* `launcher.suspend` takes a boolean. True releases the input subsystem
  for playback. The next poll resumes. `launcher.close` takes empty input
  and suspends for playback before closing and releasing the table.

## Paste policy

Send UTF-8 bytes directly to `redirection.allows_paste`. The boolean result
uses the process-wide selected byte limit. Empty or NUL-containing text
fails. A corrupt selection disables paste for the process. The application
still checks the local gesture and session grant. No clipboard is read or
written by this operation.
