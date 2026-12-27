# Desktop session and supervised provider layers

Open `desktop` once per stream in trusted host code. The host chooses authorized providers, checks the source and negotiated media formats, grants operations, decides admission and owns transport. The SDK retains its timeline across source reopens. The CPU adapter copies image bytes. Use the [encoder interface](encoder.md) directly for DMA-BUF imports.

The configuration defaults to `{}`. Optional `timeout_ms` sets the per-call wait budget (1–60000, default 1000). Optional positive `repeat_ns` enables the SDK's cadenced capture adapter on idle polls. Only a successful idle poll can repeat an image. An invalid or failed result clears the retained image. Optional `cleanup:true` requests explicit cleanup callbacks when each provider retires.

Peer methods can run concurrently on worker threads. Keep their registration alive until release, including through asynchronous retirement. Never reenter the same endpoint. Empty input is sufficient for methods without arguments. Control results are JSON, with null for acknowledgements. A busy queue returns BUSY. A timeout can follow an accepted request, so avoid automatically replaying operations. Worker calls must be bounded even when the caller's own wait has expired.

## Frame ownership

1. Call `capture.start` to connect the peer to the timeline. The SDK calls `desktop.capture` for each poll. Return a validated CPU picture in [encoder wire format](encoder.md), zero bytes for idle or a failure status on error.
2. Call `first` to wait for the initial picture, or `capture` to poll once. Alternatively call `request` and then `wait` or `try_wait`. BUSY from `try_wait` leaves the pending request available for a later poll.
3. Each completed poll yields either JSON null for idle or metadata with `sequence`, `timestamp_ns`, `dimensions` and `kind`. A staged picture belongs to this endpoint until consumed. To supply an image directly, `stage` accepts a CPU picture and returns the timeline-adjusted metadata.
4. Consume the picture with `take` for its binary encoder representation, `discard` to drop it, or an encoder submission below. A second staging request while a picture or request is pending fails.
5. `capture.retire` discards any pending receipt or staged picture and retires capture. `capture.retire_async` starts retirement without waiting for cleanup. Reopen on this endpoint to preserve the timeline and encoder. Coordinate asynchronous cleanup before reusing a provider.

## Encoder qualification

Pass `encoder.start` an object with `provider` set to `"callback"` or `"ffmpeg"`, an encoder `config` object, and optionally `require` for a specific backend. The FFmpeg provider requires the `vibeshine-encode` feature. A callback provider uses the same peer and `encoder.*` callbacks as the encoder domain. Startup uses a host-managed admission request and returns the selected backend. Read `audit` for the last 128 policy records and `stopped` for request rejection. A local provider failure alone cannot terminate a stream.

- `qualify` consumes the first staged picture and continues polling capture and output until the SDK qualifies a coded picture or the budget expires. Supply only compatible images. The host can inspect first-picture metadata and discard before qualification.
- `submit` consumes one staged picture. `poll` checks output independently. `encoder.selected` reports the current backend and `encoder.control` accepts an SDK encoder control.
- After retiring capture and consuming any staged picture, `drain` collects delayed pictures. `encoder.close` drops the encoder.

The output of `qualify`, `submit`, `poll` and `drain` is a sequence of records. Each starts with a four-byte unsigned little-endian length followed by that many bytes in the [encoder output format](encoder.md). Zero bytes means no output.

## Independent workers

The first method call creates the corresponding SDK layer. `layers.close` retires these auxiliary layers. With cleanup enabled, capture, session, input and audio retirement call `desktop.<layer>.cleanup` with empty input and expect a success status.

| Method | Peer method | Input and output |
| --- | --- | --- |
| session.prepare | desktop.session.prepare | SDK StreamInfo to StreamPlan, JSON |
| session.event | desktop.session.event | SDK SessionEvent to acknowledgement |
| input.apply | desktop.input.apply | SDK InputEvent to acknowledgement |
| input.feedback | desktop.input.feedback | Empty to GamepadFeedback array |
| audio.packet | desktop.audio.packet | JSON timeout in nanoseconds, sent as eight little-endian bytes to the peer. Return empty for idle or an eight-byte little-endian sequence followed by Opus bytes |
| audio.retire_async | none | Retire without blocking |
| service.invoke | desktop.service.invoke | Raw request and reply, immediate slot acquisition |
| service.ready | desktop.service.invoke | Wait for an available slot within the deadline |
| service.reserve | desktop.service.authorize then desktop.service.invoke | After slot reservation the trusted peer must return byte 1 for the exact request. Any other reply releases the slot without forwarding |

These worker calls supplement direct provider interfaces. The host must verify each caller and grant before dispatching. A service response retains the application's own completion framing. Failed or malformed capture, audio, input and session replies produce a log-safe SDK failure.
