# Capture, input, video, limiter and frame processor

Open the `capture` domain once per provider instance on its owner thread. The optional configuration fields are `deadzone` (unsigned 16-bit), `invert_left_y` and `invert_right_y` (booleans), defaulting to zero and false. Use a trusted provider callback for the operations below that invoke a peer. The embedding host must select the provider and verify the caller's permission before dispatching any input, media or launch operation.

Calls are synchronous. Pass zero bytes for omitted inputs. The callback's successful return fulfills the operation, including a legitimate idle result. Return an error for an unavailable result. Failures propagate to the caller for host assessment. A failed operation has no power to reject a stream. Report scoped warnings and audited denial details in the provider before returning. Call `cleanup` explicitly to observe release failures.

## Input

The wire format mirrors the [SDK stream types](../host/src/stream.rs). For example, `{"Key":{"usage":4,"pressed":true}}`, `{"Text":"é"}`, and `{"GamepadArrival":{"pad":0}}` are input events. Text is 1–32 UTF-8 bytes. Controller slots range from 0 through 15. One feedback batch might be `[{"pad":1,"effect":{"Rumble":{"low":300,"high":50}}}]`. PCM is an array of exactly 960 unsigned bytes.

| Method | Input | Result |
| --- | --- | --- |
| `input.slot` | Event | Controller slot or JSON null |
| `input.adjust` | Event | Event with configured stick transforms |
| `input.apply` | Original event | Sends adjusted event once to same-named callback, returns empty |
| `input.feedback` | Empty | Same-named callback returns feedback batch without blocking. An empty JSON array means idle |
| `input.attenuate` | Object with `events` batch, `rumble_percent` and `haptics_percent` (unsigned bytes) | Adjusted batch |

## Video

* `capture.frame` asks the callback of the same name for a frame. `video.encode` sends a nonempty frame to its matching callback and returns the encoded output. Both use raw bytes. Empty replies indicate idle capture or buffered output.
* `capture.encode` acquires a frame and forwards it directly to the video provider if present. The paired providers agree on timing, format and synchronization metadata. This byte-buffer path copies at the foreign interface.
* `black.open` takes `[width,height]` with both dimensions from 1 through 8192. `black.frame` returns tightly packed opaque black RGBA8 bytes from the SDK's input-only source. `black.packet` takes a JSON integer (unsigned 64-bit host monotonic timestamp in nanoseconds) and returns a CPU [encoder packet](encoder.md) with the supplied timestamp, source sequence and full-range sRGB color. Both calls advance the same sequence, beginning at 1. The caller owns pacing and timestamps. Respect the shared ABI buffer limit.
* `cleanup` retires used peer providers in video, capture, input order via `video.cleanup`, `capture.cleanup`, `input.cleanup` with empty inputs. Release held keys and gamepads here. Each runs once even if a previous cleanup fails. Closing implicitly attempts the same releases.

## Limiter

`limiter.resolve` takes optional boolean fields `enabled`, `virtual_display_active`, `auto_virtual_frame_generation`, `frame_generation_active` and optional rates `configured`, `lossless_scaling_limit`, `client_display_rate`, `stream_rate` in millihertz from 1 through 1000000. It returns `{"requested":true,"rate":59940}` or equivalent with a nullable rate. Use verified launch facts.

`limiter.prepare` forwards a single millihertz integer to its matching callback. Return a JSON object mapping names to UTF-8 strings or null for removal. The default keys are `DXVK_FRAME_RATE`, `VKD3D_FRAME_RATE`, `DXVK_CONFIG`, `MANGOHUD`, `MANGOHUD_CONFIG`, `MANGOHUD_FPS_LIMIT` and `LD_PRELOAD`. The host can authorize further child-only keys at open time with `"limiter_keys":["FPS"]`. Empty keys, NUL and equals signs are rejected. For non-Unicode values use `{"unix":[255]}` on Unix or `{"wide":[55296]}` on Windows. The endpoint returns the proposed edits. Only the host may approve and apply them to the authorized child. Treat loader overrides as executable code.

## Linux frame processor

Use `processor.validate` with `{"width":1920,"height":1080}` to check the negotiated dimensions. The worker can also borrow the `input` and `output` callback views of kind `dmabuf.fd` during `processor.frame`. Their addresses encode descriptor plus one.

Use only dedicated, disposable linear XRGB8888 sRGB DMA-BUF pairs with independent allocations, native sync-file fences and an approved worker. Never reuse these allocations. File descriptors passed in are borrowed and duplicated. Keep them open until their use completes.

1. In the isolated worker, call blocking `processor.serve` with the SDK's granted environment and stdin transport. The callback receives `processor.start` with the negotiated format, then `processor.frame` with `input` and `output` borrowed descriptors, `sequence` and `timestamp_ns`. Return the completion fence as a JSON integer and keep it open until the next callback or `processor.cleanup`. Never retain a frame descriptor. Only the worker owns its original fence.
2. In the broker, `processor.open` takes `{"socket":7,"format":{"width":1920,"height":1080},"timeout_ms":1000}` for an approved, dedicated Unix socket. The broker supplies a local `processor.active` callback that checks current authorization and returns exactly `true` while authorized. The SDK checks this gate after waiting for acquire fences and again before publishing output.
3. `processor.process` takes `{"input":{"fd":8,"fence":9},"output":{"fd":10,"fence":11},"sequence":1,"timestamp_ns":1234,"timeout_ms":100}`. A successful reply contains the SDK `decision` and a borrowed `fence` valid up to the next process, replacement or close. A null fence means no output. On failure discard both allocations, retire the worker, and reopen using fresh authorization and a fresh socket.

## Ordered stream hooks

The trusted host can supply a `hooks` object at open time. For example, this config installs two capture hooks and one video hook.

```json
{"hooks":{"capture":["outer","inner"],"video":["filter"],"guarded":true}}
```

Each of `input`, `feedback`, `capture`, `video`, `typed_capture` and `typed_video` accepts up to 32 distinct names in outermost-first order. Use 1–64 ASCII letters, digits, underscores or hyphens. The SDK consumes the continuation internally. With both capture hooks active, dispatch goes through `hook.capture.outer.before`, `hook.capture.inner.before`, `capture.frame`, `hook.capture.inner.after`, then `hook.capture.outer.after`.

* The `before` callback receives the stage's ordinary input. Reply with zero bytes to forward unchanged, a binary byte 1 followed by a replacement input to forward once, or a binary byte 2 followed by the completed result to bypass inner hooks and the provider. A replacement event is validated without repeating stick adjustments.
* After a successful continuation, `after` receives its ordinary output. Reply with zero bytes to preserve it or a binary byte 2 followed by the transformed output. Preserve the distinction between idle and delivered output. The SDK rejects changes to that distinction without a disposition. Hooks receive no `after` for an error or their own short circuit.
* Input uses event JSON and an empty result. Feedback uses an empty input and a JSON batch. Capture uses an empty input and frame bytes. Video uses frame bytes and packet bytes. Return an error for a failed hook. A failed return hook cannot undo an input event already applied.
* With `guarded` enabled the trusted dispatcher receives `hook.<stage>.<name>.active` with empty input before each hook and again before handing it the downstream result. Only an exact `true` reply permits that step. Withdrawal bypasses the hook. The host must bind these checks to its own current grants. The default is unguarded dispatch for trusted linked hooks.

## Structured frames and callback ownership

For frames with timing, color and synchronization metadata, use the [encoder frame packet](encoder.md) with a JSON metadata line and binary body. The typed stages use their own `typed_capture` and `typed_video` hook arrays. Hooks may replace a frame with a validated packet that references previously registered resources. They cannot extend the lifetime of a borrowed view.

| Call | Behavior |
| --- | --- |
| `native.capture` | Ask `native.frame` for a packet. If present, lend it to `native.observe` and return JSON true. Empty capture returns false |
| `native.pipeline` | Ask `native.frame` for a packet. Pass available frames to `native.encode` and return encoded bytes. Empty replies indicate idle or buffered output |
| `native.encode` | Submit one packet through the typed video stack and return encoded bytes |

Register texture and fence names through the endpoint resource API before dispatch. Native callbacks borrow `texture` (kind `d3d11.texture` or `cv.pixel_buffer`) and, where required, `fence` (kind `d3d11.fence`). CPU frames provide a read-only `pixels` byte view. DMA-BUF frames provide `plane0` through `plane3` and any corresponding `fence0` through `fence3`. Descriptor view addresses encode the descriptor plus one. View names apply only on the callback thread for the synchronous call. Finish reading and synchronizing before return. Never close or retain a borrowed descriptor. The provider must keep the original DMA-BUF and fence descriptors returned by `native.frame` or a replacement hook live throughout the enclosing operation. The adapter duplicates them for the typed frame and drops the duplicates after use. Typed and raw paths share capture and video cleanup callbacks.

## Android ImageReader

After obtaining MediaProjection consent, call `android.open`. Marshal image submissions, capture polls and revocation to the owner thread. The application owns consent, ImageReader and image lifetime. `android.submit` takes a UTF-8 JSON line followed by a newline and RGBA_8888 bytes starting at the first visible pixel. For example, use `{"width":2,"height":1,"row_stride":12,"pixel_stride":4,"sequence":4,"timestamp_ns":100}` followed by at least eight bytes. Optional `color` uses the encoder ColorInfo schema. Sequence and monotonic timestamp come from the host. Keep the image alive through submission.

The reply is JSON `"Queued"` or `"Replaced"`. A malformed image leaves a previous submission pending. `android.capture` consumes the newest accepted submission and returns a packed CPU encoder frame or zero bytes when idle. `android.frame` converts a single supplied plane directly with the same format. Call `android.close` immediately on revocation. This discards pending pixels. Require fresh consent before opening another projection.

## DRM gamma calibration

On Linux and FreeBSD, `gamma.pack` converts a JSON object such as `{"drm_card":0,"crtc_id":11,"blob_id":7,"entries":[[0,0,0],[65535,65535,65535]]}` to the little-endian DMA-BUF gamma sidecar. `gamma.read` returns the source and entries. Prefix the sidecar with three little-endian u16 channels for `gamma.sample` to receive the interpolated JSON RGB triplet.
