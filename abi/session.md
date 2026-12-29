# Session listeners and stream transforms

Open `session` with one trusted peer per authorized session. The host must verify grants before each operation and close the handle on revocation. This adapter attaches the peer through the [portable C ABI](../host/portable/include/streaming_portable.h). Native libraries and surfaces are selected only by trusted host registrations. A method payload cannot supply a library path or pointer.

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

## Host services and listener ownership

By default the listener runs synchronously on the host's thread. To lend a host service, add `"services":[{"interface":"settings","major":1,"operation":"get"}]` to the config. During `session.prepare` and `session.event`, use [streaming_service_v1](include/streaming_resources.h) with `settings/1/get` and opaque bytes. The existing portable runtime validates identifiers and limits requests and replies to 1 MiB. The host peer receives `session.service/settings/1/get` only for the exact authorized triple. The host must bind identity and recheck current permissions before accessing any real service. The service callback cannot invoke its own continuation. No service remains available after the outer call returns.

Two other listener configurations are available.

* With `{"owner_thread":true}`, the SDK exports the attached listener through a private supervised owner thread. The listener must support dispatch and cleanup on that thread. Its deadline and cleanup behavior follow [the export adapter](../host/portable/session/src/export.rs). Omit service grants, observation and plugin methods in this mode.
* With `{"library":true}`, bind the approved library path as a [portable.library registration](portable.md#open-and-start) and call `load` with `{"resource":"approved","rollback":true}`. The optional rollback flag requests a separate cleanup diagnostic in the JSON failure message. The listener owns its native cleanup. The path registration remains pinned until cleanup. The host may supply a peer for service grants or transforms. Use an independent endpoint for worker publication.

## Host-selected callbacks

* `application` accepts StreamInfo once on a fresh authorized launch. Attach resources in `session.application` and release them in `session.application.cleanup`, even after partial initialization. Return empty bytes from both. Keep the handle alive across resumes. During setup, the [provider context services](state.md#one-shot-worker-execution) are available through `streaming_service_v1`. The SDK cancels helpers, joins them and unwinds `worker.defer_cleanup` actions before `session.application.cleanup`. Application reservations last across pauses and are released at explicit cleanup or close when teardown succeeds.
* `input` and `feedback` require successful preparation and their individual config flags. Their callbacks are `session.input` and `session.feedback`. Return a transformed [input event or feedback batch](capture.md) in the same JSON shape. Preserve event type, controller slot, feedback count and effect kind. The host receives the transformed value and owns actual device I/O.
* `invoke/player.control/2/get` forwards bytes to `session.invoke/player.control/2/get` for the grant above. Names and majors must match exactly. Request and reply have the portable 1 MiB limit.
* Call `outcome` with empty input immediately after `invoke/*`, `opus/*`, `video/*`, `raw/*` or `native` to read a listener decision without changing its binary reply. It returns JSON `null` for fulfillment, or an object keyed by `degraded`, `fallback` or `failure` containing `reason`, `effect` and `audit_id`. Failures also carry a numeric portable `status` alongside `failure`. The next operation other than `outcome` clears this record. Local validation errors and denied grants leave it null.
* `cleanup` explicitly retires the listener and its application resources. It takes and returns empty bytes. The optional `session.cleanup` callback also takes and returns empty bytes. Check cleanup status and always close the ABI handle. Implicit close attempts remaining cleanup once.

## Read-only media

After preparation, pass binary payloads with unsigned decimal fields in the method name. Each kind requires its own entry in `observe`. Peers receive the same method prefixed by `session.` and acknowledge with empty bytes. Finish all reads before returning. An observer failure cannot authorize dropping a packet.

| Call | Payload |
| --- | --- |
| `opus/3/40000` | Opus packet at sequence 3, timestamp 40000 ns |
| `video/3/40000/1/0` | Video packet with the prepared codec, keyframe and after-invalidation flags |
| `raw/3/40000/1/1/1/4/4` | CPU frame with width, height, portable pixel format, then stride and byte length for each plane |

For multiple planes concatenate them in format order. The adapter packs a contiguous callback payload for multiplane CPU data. For provider-side filtering, see [audio](audio.md), [capture](capture.md) and [encoder](encoder.md).

For borrowed GPU images grant `raw` and call `native` with the [portable native frame](portable.md#read-only-observation) object only. The endpoint supplies the prepared stream. For example, a host may bind a DMA-BUF as `source` of kind `dmabuf.fd` using the original descriptor plus one as the opaque address and zero length.

```json
{"sequence":2,"timestamp_ns":123,"width":2,"height":2,
 "surface":{"storage":"dmabuf","fourcc":875713112,"modifier":0,
            "planes":[{"resource":"source","stride":8,"offset":0}]}}
```

Ready shared D3D11 NT handles, retained Core Video pixel buffers and Android hardware buffers use the same registered kinds as the portable domain. A peer receives `session.native` with JSON stream and media descriptors and accesses planes and fences through `streaming_view_v1`. Check layout and synchronization on the actual device, wait for acquire fences, finish all reads before returning, and acknowledge with empty bytes. Never retain or close borrowed handles. A successful operation returns JSON null or a diagnostic describing fallback or degradation.

## Per-generation stream hooks

Set `"stream_context":true` to receive `session.stream.install` with StreamInfo once after successful listener preparation and before installing input, feedback and media hooks. This optional callback requires a trusted peer. It borrows the generation's [provider context](state.md#one-shot-worker-execution) for reservations, diagnostics, helper jobs and teardown. Return empty bytes to continue. For example, call `worker.reserve` with `{"after_release":"camera.preview"}`, then register `worker.defer_cleanup` with `"camera.preview"` immediately upon acquisition. Handle `worker.cleanup` with that label and return JSON null to confirm release. A failed install unwinds acquired resources immediately, fails `prepare` and leaves the stream unprepared. A successful one owns its resources until its generation retires. Transform callbacks receive no setup services.

Enable only authorized filters in the config, for example `{"pipeline":{"capture":true,"encoder":true,"audio":true,"monitor":["raw","video","opus"]}}`. A successful preparation installs the hooks. A new preparation, matching pause, abort, end or cleanup releases the old group.

* `stream.capture` takes an [encoder input packet](encoder.md) containing a leased DMA-BUF on Linux or an encoder frame on Windows, macOS or Android. The peer receives `session.capture`. Reply with empty bytes to preserve the input, or return a complete replacement packet with the same sequence, timestamp, storage kind and dimensions. The synchronous consumer `session.capture.output` receives the result while still borrowed and supplies the operation reply. Return only owned output.
* `stream.encoder` takes the same encoder input format. The peer can transform it via `session.encoder.input` under the same replacement rules. `session.encoder.submit` receives the changed frame and returns a complete encoder output packet or pending marker. `session.encoder.output` can preserve a coded packet by returning empty bytes or replace it with another output packet with matching timing. Codec metadata must agree with negotiation. For multiple units, prefix a zero byte and append each output as its little-endian u32 length followed by that many packet bytes. The encoder result uses a regular packet for one unit and this packed form for any other delivered count. A pending marker stays distinct from a delivered empty list.
* `stream.audio` takes a little-endian u64 sequence and nonempty Opus bytes for an audio-enabled stream. The peer receives `session.audio/<sequence>` with the payload alone. Return empty bytes to preserve it or supply the replacement payload. The call returns the final payload without a sequence prefix.

Each selected monitor uses an independent portable instance. `raw` and `video` require the encoder pipeline. `opus` requires the audio pipeline. `session.monitor` receives a read-only [portable media descriptor and views](portable.md#read-only-observation), seeing the encoder input after input edits, the coded result before output edits, or the original Opus packet. Return empty bytes. The SDK reports a failed monitor and continues delivery. These native filters and observers require trusted code and explicit host authorization.

## Signed workers

In a dedicated worker with SDK-owned stdin/stdout, open with `{"worker":true}` and a peer. Call blocking `publish` on a fresh handle. The existing worker protocol verifies the Moonlight caller before callbacks. Close the handle after publication ends.

| JSON request | Peer callbacks |
| --- | --- |
| `{"interface":"example.session","mode":"listener"}` | `session.prepare`, `session.event` |
| `{"interface":"example.frame","mode":"frame"}` | `session.frame_plan` returns a completion containing a ColorMatrix |
| `{"interface":"example.plans","mode":"processing","operations":["input_plan","audio_plan"]}` | `session.input_plan`, `session.audio_plan`. Other supported operations are `gamepad_plan` and `launch_plan` |

Plan callbacks receive StreamInfo. Return a completion with the [typed plan](../host/src/session/processing.rs) or, for processing operations, a null value to abstain.

### Optional per-channel fields

The signed processing worker can use these fields in a plan reply. Omit them for older hosts, which reject unknown fields. The existing permission, application and slot checks apply.

* An audio plan may add `"compression":[4000,25]`. Each signed PCM16 sample keeps its sign and the first 4000 magnitude units after gain, plus 25 percent of the excess. The threshold range is 0–32767 and the retained percentage range is 0–100. The standalone `audio_plan` validator still returns only the base gains.
* An input plan may add `"vertical_percent":125` to override the vertical sensitivity, in the same range of 1–200. The standalone `input_plan` validator returns the horizontal percentage.
* A gamepad plan may add `"right_deadzone":17000`, `"high_percent":25` and `"right_haptics_percent":10`. The other channels use the existing stick deadzone, rumble percentage and haptics percentage respectively. Both standalone gamepad transforms honor these fields.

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
| `matrix.rows` | Matrix → validated coefficients |
| `matrix.write`, `matrix.read`, `matrix.clear` | Write with `[matrix,tuning]`, read or clear with the tuning object. Read returns null for a missing or invalid plan. Unrelated tuning entries survive edits |
| `gamepad.plan` | `[slots,deadzone,rumblePercent,hapticsPercent]` → validated gamepad plan |
| `launch.new` | `[appId,generation,keepVisible,disableRendererVsync]` → launch plan or null |
| `launch.for_stream` | `[stream,keepVisible,disableRendererVsync]` → launch plan or null for ineligible streams |
| `desktop.managed` | Empty bytes → managed desktop resource names |
| `desktop.resources` | JSON primary slot name → resource claims. Use desktop-launch, client-desktop, gamepads or job-limiter. This does not reserve a device |

## Linked application probes

Use only host-owned probes. The peer must bind all three to the approved application and take no resource leases for these queries.

* `launch.current` sends an empty request to `session.launch.current`. Return the current target key as a JSON string or null. Invalid identifiers produce null.
* `workload.generation` calls `session.workload.generation` with empty bytes and returns a JSON generation or null.
* `workload.owns` takes `[generation,pid,creationStamp]` and returns a boolean. The SDK checks the active generation before and after the `session.workload.member` callback, which takes `[pid,creationStamp]` and returns a boolean. A failed probe yields an operation error.

## Worker conformance

From `abi/`, set `STREAMING_ABI_LIBRARY` to the absolute path of the built shared library and run `python3 -B src/session/worker_test.py`. Each worker runs in a fresh Python process. The test checks both v3 and v4 stdio framing, refusal of an unrecognized caller, a subsequent successful response and shutdown on EOF. It supplies the broker side of the pipe locally. Package signatures and OS sandbox enforcement require separate tests.
