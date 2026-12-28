# Desktop output and checked streams

Open `sound` with `{}` and a trusted host peer in a `host-modules` build.
Use a separate handle and peer context for each session. One stream or
standalone effect can be active at once. Opening the handle accesses no device.

## Start a stream

- `checked.open` takes no input. Supply a host-owned stream through the
  [audio provider callbacks](audio.md) `audio.open`, `audio.next_packet` and
  `audio.cleanup`. The peer owns device selection, partial-start rollback
  and cleanup. No packet hooks run here.
- `desktop.open` accepts `{"duration_ms":5}` or `{"duration_ms":10}`.
  Linux and Windows also accept an optional `plan` with the stereo levels below.
  The host chooses the output. Request fields for sources or devices are invalid.

Before starting desktop capture, the peer receives `sound.authorize` with
the negotiated settings, for example
`{"platform":"linux","duration_ms":5,"plan":null}`. Check the session and
its permissions in the trusted callback. Return one of the following.

| Host decision | Example reply |
| --- | --- |
| Approve default playback | `{"status":"approved","source":"default"}` |
| Approve a named Linux sink | `{"status":"approved","source":{"sink":"seat_1"}}` |
| Deny capture | `{"status":"denied","reason":"No session grant","audit_id":35}` |

The denial reason must be log-safe. The audit ID is optional. An invalid
reply or callback failure never authorizes capture. Use `cleanup` when
authorization ends. Each subsequent open requires fresh approval.

- Linux captures only an output monitor. Use the sink name without the
  `.monitor` suffix. If `STREAMING_AUDIO_MONITOR_SOURCE` overrides the default
  monitor, approve a named sink explicitly. The host owns the environment.
- Windows requires `require_session_audio` (boolean) in every approval.
  A named sink is a WASAPI render endpoint ID. `desktop.inspect` takes no input
  and checks the default desktop endpoint only when the host replies `true`
  to `sound.authorize_inspection` with request `{}`. It returns a JSON boolean
  indicating remote session ownership and reads no samples.
- macOS uses ScreenCaptureKit with existing host consent. Select `"default"`
  and omit the plan. Named outputs and in-capture effects are unsupported.

## Read packets and retire

Both open methods return the [audio status frame](audio.md#status-frame).
Only a successful open creates a stream. For `next_packet`, send the timeout
in nanoseconds as an unsigned little-endian 64-bit integer. Read the frame
tag to distinguish idle, a sequenced Opus packet and operation failure.
Preserve audit IDs and leave retry or fallback decisions to the host.

The SDK checks each packet decision. When a peer sends a well-formed
packet with a contradictory decision, the checked stream preserves the
observed packet and reports a violation. Invalid explanations become an
explicit pending decision. A malformed frame fails the call.
`sound.diagnostic` receives a JSON SDK diagnostic and expects an empty reply.
Failed logging does not change the observed result.

`cleanup` takes no input and retires the current stream or effect even
on a cleanup warning. Read the empty reply or JSON `reason` and optional
`audit_id`. Closing the handle retires any remaining stream once.
Keep the peer context alive through final release.

## Apply a stereo plan

For caller-supplied PCM, pass `{"left_percent":50,"right_percent":100}` to
`processing.open`. Send complete interleaved signed little-endian 16-bit
stereo frames to `processing.apply`. The reply contains the processed bytes.
Each percentage must be between 0 and 100.

For standalone effects and desktop plans the host receives `sound.plan_active`
with the plan before each block. Return JSON `true` only while this session's
plan remains approved. The callback can run on the capture thread and must
never block. It receives no PCM. Any other reply or callback failure restores
original levels permanently for that stream. An effect cannot enforce privacy
or mute. Native capture applies it before Opus encoding.

## C fixture

On Linux with `LIBDIR` pointing to the built shared library, run the following
from the ABI directory. The fixture uses synthetic packets and PCM only.

```sh
cc -std=c11 -Wall -Werror -Iinclude src/sound/conformance.c \
    -L"$LIBDIR" -lstreaming_abi -o "$LIBDIR/sound-test"
LD_LIBRARY_PATH="$LIBDIR" "$LIBDIR/sound-test"
```
