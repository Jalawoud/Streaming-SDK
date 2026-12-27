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
* `black.open` takes `[width,height]` with both dimensions from 1 through 8192. `black.frame` returns tightly packed opaque black RGBA8 bytes from the SDK's input-only source. The caller owns pacing and timestamps. Respect the shared ABI buffer limit.
* `cleanup` retires used peer providers in video, capture, input order via `video.cleanup`, `capture.cleanup`, `input.cleanup` with empty inputs. Release held keys and gamepads here. Each runs once even if a previous cleanup fails. Closing implicitly attempts the same releases.

## Limiter

`limiter.resolve` takes optional boolean fields `enabled`, `virtual_display_active`, `auto_virtual_frame_generation`, `frame_generation_active` and optional rates `configured`, `lossless_scaling_limit`, `client_display_rate`, `stream_rate` in millihertz from 1 through 1000000. It returns `{"requested":true,"rate":59940}` or equivalent with a nullable rate. Use verified launch facts.

`limiter.prepare` forwards a single millihertz integer to its matching callback. Return a JSON object mapping names to UTF-8 strings or null for removal. The supported keys are `DXVK_FRAME_RATE`, `VKD3D_FRAME_RATE`, `DXVK_CONFIG`, `MANGOHUD`, `MANGOHUD_CONFIG`, `MANGOHUD_FPS_LIMIT` and `LD_PRELOAD`. The endpoint returns the proposed edits. Only the host may approve and apply them to the authorized child. Treat loader overrides as executable code.

## Linux frame processor

Use only dedicated, disposable linear XRGB8888 sRGB DMA-BUF pairs with independent allocations, native sync-file fences and an approved worker. Never reuse these allocations. File descriptors passed in are borrowed and duplicated. Keep them open until their use completes.

1. In the isolated worker, call blocking `processor.serve` with the SDK's granted environment and stdin transport. The callback receives `processor.start` with the negotiated format, then `processor.frame` with `input` and `output` borrowed descriptors, `sequence` and `timestamp_ns`. Return the completion fence as a JSON integer and keep it open until the next callback or `processor.cleanup`. Never retain a frame descriptor. Only the worker owns its original fence.
2. In the broker, `processor.open` takes `{"socket":7,"format":{"width":1920,"height":1080},"timeout_ms":1000}` for an approved, dedicated Unix socket. The broker supplies a local `processor.active` callback that checks current authorization and returns exactly `true` while authorized. The SDK checks this gate after waiting for acquire fences and again before publishing output.
3. `processor.process` takes `{"input":{"fd":8,"fence":9},"output":{"fd":10,"fence":11},"sequence":1,"timestamp_ns":1234,"timeout_ms":100}`. A successful reply contains the SDK `decision` and a borrowed `fence` valid up to the next process, replacement or close. A null fence means no output. On failure discard both allocations, retire the worker, and reopen using fresh authorization and a fresh socket.

## Ordered stream hooks

The trusted host can supply a `hooks` object at open time. For example, this config installs two capture hooks and one video hook.

```json
{"hooks":{"capture":["outer","inner"],"video":["filter"],"guarded":true}}
```

Each of `input`, `feedback`, `capture` and `video` accepts up to 32 distinct names in outermost-first order. Use 1–64 ASCII letters, digits, underscores or hyphens. The SDK consumes the continuation internally. With both capture hooks active, dispatch goes through `hook.capture.outer.before`, `hook.capture.inner.before`, `capture.frame`, `hook.capture.inner.after`, then `hook.capture.outer.after`.

* The `before` callback receives the stage's ordinary input. Reply with zero bytes to forward unchanged, a binary byte 1 followed by a replacement input to forward once, or a binary byte 2 followed by the completed result to bypass inner hooks and the provider. A replacement event is validated without repeating stick adjustments.
* After a successful continuation, `after` receives its ordinary output. Reply with zero bytes to preserve it or a binary byte 2 followed by the transformed output. Preserve the distinction between idle and delivered output. The SDK rejects changes to that distinction without a disposition. Hooks receive no `after` for an error or their own short circuit.
* Input uses event JSON and an empty result. Feedback uses an empty input and a JSON batch. Capture uses an empty input and frame bytes. Video uses frame bytes and packet bytes. Return an error for a failed hook. A failed return hook cannot undo an input event already applied.
* With `guarded` enabled the trusted dispatcher receives `hook.<stage>.<name>.active` with empty input before each hook and again before handing it the downstream result. Only an exact `true` reply permits that step. Withdrawal bypasses the hook. The host must bind these checks to its own current grants. The default is unguarded dispatch for trusted linked hooks.
