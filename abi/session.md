# Session listeners and stream transforms

Open `session` with one trusted peer per authorized session. The host must verify grants before each operation and close the handle on revocation. This adapter attaches the peer through the [portable C ABI](../host/portable/include/vibeshine.h). It accepts neither a library path nor a native pointer.

All fields below are optional. Booleans default to false, lists to empty. Omit the peer for standalone plan operations.

```json
{
  "invoke": [{"interface": "player.control", "major": 2, "operation": "get"}],
  "observe": ["opus", "video", "raw"],
  "input": true,
  "feedback": true,
  "application": true,
  "cleanup": true
}
```

## Listener calls

Pass one JSON [StreamInfo](../host/src/session.rs) to `prepare`. For example,

```json
{"session_id":1,"generation":4,"resuming":false,"app_id":3,
 "width":640,"height":480,"fps":60,"bitrate_bps":1000000,
 "codec":"H264","bit_depth":"Eight","chroma":"Yuv420",
 "hdr_requested":false,"audio":true,"audio_duration_ms":5,
 "controller":true,"haptics_pcm":false}
```

The peer receives `session.prepare` with that data. Return a JSON completion. For example,

```json
{"result":{"Ok":{"rumble_percent":50}},"decision":{"disposition":"Fulfilled"}}
```

The host receives the validated completion. The SDK fills omitted plan fields with null. A plan is a suggestion. The host controls device eligibility, encoder selection, fallback and stream admission.

For `event`, send an object with `stream` and `phase`. Phases include `"preparing"`, `"activated"`, `"connected"`, `"paused"`, `"aborted"`, `"ended"`, and application events such as `{"application":"running"}`. The peer receives `session.event` and returns a completion with `{"Ok":null}` as its result. Pause, abort and end retire transforms and observation for the matching generation. Prepare again for a resume.

Always check the returned completion even when C dispatch succeeds. A provider failure uses `{"Err":null}` and a changed disposition. The [decision](../host/src/outcome.rs) must match the result. Include a log-safe cause, effect and any upstream audit ID. For example,

```json
{"result":{"Err":null},"decision":{
  "disposition":{"Changed":"FailOperation"},
  "explanation":{"warning":"Session provider unavailable",
    "reason":"Device busy","outcome":"No preference is available",
    "operation":"session.prepare","action":"FailOperation","audit_id":42}}}
```

`UseFallback` and `Degrade` require successful values. An unanswered or contradictory decision becomes a diagnosed operation failure. The portable listener reports the reason, effect and receipt independently of logging success.

## Host-selected callbacks

* `application` accepts StreamInfo once on a fresh authorized launch. Attach resources in `session.application` and release them in `session.application.cleanup`, even after partial initialization. Return empty bytes from both. Keep the handle alive across resumes.
* `input` and `feedback` require successful preparation and their individual config flags. Their callbacks are `session.input` and `session.feedback`. Return a transformed [input event or feedback batch](capture.md) in the same JSON shape. Preserve event type, controller slot, feedback count and effect kind. The host receives the transformed value and owns actual device I/O.
* `invoke/player.control/2/get` forwards bytes to `session.invoke/player.control/2/get` for the grant above. Names and majors must match exactly. Request and reply have the portable 1 MiB limit.
* `cleanup` explicitly retires the listener and its application resources. It takes and returns empty bytes. The optional `session.cleanup` callback also takes and returns empty bytes. Check cleanup status and always close the ABI handle. Implicit close attempts remaining cleanup once.

## Read-only media

After preparation, pass binary payloads with unsigned decimal fields in the method name. Each kind requires its own entry in `observe`. Peers receive the same method prefixed by `session.` and acknowledge with empty bytes. Finish all reads before returning. An observer failure cannot authorize dropping a packet.

| Call | Payload |
| --- | --- |
| `opus/3/40000` | Opus packet at sequence 3, timestamp 40000 ns |
| `video/3/40000/1/0` | Video packet with the prepared codec, keyframe and after-invalidation flags |
| `raw/3/40000/1/1/1/4/4` | CPU frame with width, height, portable pixel format, then stride and byte length for each plane |

For multiple planes concatenate them in format order. The adapter packs a contiguous callback payload for multiplane CPU data. Use the native portable media interface for borrowed GPU surfaces. For provider-side filtering, see [audio](audio.md), [capture](capture.md) and [encoder](encoder.md).

## Signed workers

In a dedicated worker with SDK-owned stdin/stdout, open with `{"worker":true}` and a peer. Call blocking `publish` on a fresh handle. The existing worker protocol verifies the Moonlight caller before callbacks. Close the handle after publication ends.

| JSON request | Peer callbacks |
| --- | --- |
| `{"interface":"example.session","mode":"listener"}` | `session.prepare`, `session.event` |
| `{"interface":"example.frame","mode":"frame"}` | `session.frame_plan` returns a completion containing a ColorMatrix |
| `{"interface":"example.plans","mode":"processing","operations":["input_plan","audio_plan"]}` | `session.input_plan`, `session.audio_plan`. Other supported operations are `gamepad_plan` and `launch_plan` |

Plan callbacks receive StreamInfo. Return a completion with the [typed plan](../host/src/session/processing.rs) or, for processing operations, a null value to abstain.

## Standalone JSON operations

| Method | Input and result |
| --- | --- |
| `merge` | Array of stream plans → object containing `plan` with first valid preferences and `rejected` pairs of zero-based index and reason |
| `rgb` | `[matrix,[r,g,b],maximum]` → transformed sample. Maximum is 255, 1023 or 65535. [Matrix](../host/src/session/color.rs) rows use thousandths |
| `compose` | `[matrix,conversion]` → composed 3×4 floating point matrix |
| `audio_plan` | `{"left_percent":90,"right_percent":80}` → `[90,80]` |
| `input_plan` | `{"pointer_percent":90}` → `90` |
| `launch_plan` | `[launchPlan,streamInfo]` → whether the fresh game launch matches |
| `gamepad.input`, `gamepad.feedback` | `[gamepadPlan,event]` → single adjusted input or feedback event for selected slots |
| `screens` | `[false,[["streaming","retained"],["retained"]]]` → slot selection, lifecycle and counts. First argument permits creation. Group references by physical screen, up to eight slots. States are empty, starting, streaming, retained and stopping |

## Worker conformance

From `abi/`, set `STREAMING_ABI_LIBRARY` to the absolute path of the built shared library and run `python3 -B src/session/worker_test.py`. Each worker runs in a fresh Python process. The test checks both v3 and v4 stdio framing, refusal of an unrecognized caller, a subsequent successful response and shutdown on EOF. It supplies the broker side of the pipe locally. Package signatures and OS sandbox enforcement require separate tests.
