# Desktop session and supervised provider layers

Open `desktop` once per stream in trusted host code. The host chooses authorized providers, checks the source and negotiated media formats, grants operations, decides admission and owns transport. The SDK retains its timeline across source reopens. The CPU adapter copies image bytes. Native textures and DMA-BUF frames follow the [encoder rules](encoder.md).

The configuration defaults to `{}`. Optional `timeout_ms` sets the per-call wait budget (1–60000, default 1000). Optional positive `repeat_ns` enables the SDK's cadenced capture adapter on idle polls. Only a successful idle poll can repeat an image. An invalid or failed result clears the retained image. Optional `cleanup:true` requests explicit cleanup callbacks when each provider retires.

Peer methods can run concurrently on worker threads. Keep their registration alive until release, including through asynchronous retirement. Never reenter the same endpoint. Empty input is sufficient for methods without arguments. Control results are JSON, with null for acknowledgements. A busy queue returns BUSY. A timeout can follow an accepted request, so avoid automatically replaying operations. Worker calls must be bounded even when the caller's own wait has expired.

## Frame ownership

1. Call `capture.start` to connect the peer to the timeline. The SDK calls `desktop.capture` for each poll. Return a validated CPU, DMA-BUF or registered native picture in [encoder wire format](encoder.md), zero bytes for idle or a failure status on error.
2. Call `first` to wait for the initial picture, or `capture` to poll once. Alternatively call `request` and then `wait` or `try_wait`. BUSY from `try_wait` leaves the pending request available for a later poll.
3. Each completed poll yields either JSON null for idle or metadata with `sequence`, `timestamp_ns`, `dimensions` and `kind`. A staged picture belongs to this endpoint until consumed. To supply an image directly, `stage` accepts an encoder picture and returns the timeline-adjusted metadata.
4. Consume the picture with `take` for its CPU pixel copy, `discard` to drop it, or an encoder submission below. A second staging request while a picture or request is pending fails.
5. `capture.retire` discards any pending receipt or staged picture and retires capture. `capture.retire_async` starts retirement without waiting for cleanup. Reopen on this endpoint to preserve the timeline and encoder. Coordinate asynchronous cleanup before reusing a provider.

### Native ownership and mapping

Register opaque resources before calling `capture.start`. Grant exactly the slots the source may name, for example `{"resources":{"pixel":"d3d11.texture","sync":"d3d11.fence"},"init":true,"startup_ms":500,"sequence_offset":3}`. Core Video uses `cv.pixel_buffer` on macOS. A source that omits the resources object has no native slots. A worker pins its approved objects at creation, including during a blocked callback after asynchronous retirement. Rebinding the same name cannot change a running worker's grants. Each staged native picture retains its own owner through submission or discard. By default only CPU and independently retained immutable Core Video pictures support cadence repetition.

The optional `init` flag calls `desktop.capture.init` before the first acquisition. Optional `startup_ms` (1–60000) bounds this startup. An unsigned `sequence_offset` shifts the incoming sequence before timeline normalization and wraps at 64 bits. For synchronous one-shot acquisition on the endpoint thread, `capture.sample` supports the same grants and initialization without worker options. Keep DMA-BUF and synchronization descriptors valid until the handoff has completed. They are duplicated during decoding. No pointers are accepted in metadata.

`inspect` passes a borrowed staged image to `desktop.inspect` and returns the peer's byte reply. This leaves the picture available for submission. All picture callbacks follow the encoder borrowing rules. Use `streaming_view_v1` for views such as `texture` and `fence` only within the active callback. Never retain or release a borrowed view. CPU-only `take` refuses native pictures without consuming them.

Set `"map":true` in `capture.start` to convert frames before the timeline sees them. The worker calls `desktop.capture.map` once per available picture, including cadence repeats. The input uses the same borrowed frame and native views as `desktop.inspect`. Return byte 1 alone to keep the picture or byte 2 followed by a complete encoder picture packet to replace it. Replacement resources must be in this worker's original grants. A failed callback or malformed reply fails that capture receipt without forwarding a picture. The sequence offset applies after conversion. Keep any per-source conversion state in the peer. `capture.sample` does not run worker conversion.

For sources with explicit outcomes, pass `reported:true` in the capture options. Prefix each `desktop.capture` reply with one UTF-8 JSON line (up to 8192 bytes) and LF, then the ordinary picture packet or no bytes for idle. The header contains an SDK `decision` and optional boolean `failed`. A fulfilled header is `{"decision":{"disposition":"Fulfilled"}}`. A failure must carry an explanation. The worker checks the reported decision against the actual output. A valid picture can survive an invalid disposition, but that disposition disarms cadence repetition. A failed call never supplies a picture.

### Deadlines and cancellation

- Set `watch_stop:true` at open to let the trusted peer supply `desktop.cancelled` at qualification checkpoints. Return one zero byte to continue. Any other result interrupts the operation. This cannot cancel an already executing foreign callback.
- `first.accept` lends each picture to `desktop.accept`. Reply with byte 1 to accept it or 0 to skip it. Any other response fails the request.
- `stage.try` initiates a nonblocking submission to the timeline. `request.wake` and `stage.wake` start receipt-based capture and staging with an unpark notification. Pair these with `wait.wake` to park the opening thread within the deadline. `wait.blocking` explicitly requests an unbounded wait on a submitted operation. Use it only where the provider is guaranteed to return. BUSY during initial submission leaves the input owned by the caller.

### Source clock and immutable repeats

With `repeat_ns` set on the endpoint, `capture.start` accepts two optional flags. These callbacks run on the capture worker before `desktop.capture.map` and timeline adjustment. Neither flag applies to `capture.sample`.

- `peer_clock:true` calls `desktop.capture.clock` after each successful, fulfilled poll, including idle. Return exactly eight little-endian bytes containing the source’s monotonic nanoseconds, in the same epoch as the picture timestamps. Without the flag the SDK measures elapsed time on its own monotonic clock.
- `peer_retain:true` calls `desktop.capture.retain` with the borrowed encoder picture for each new or repeated image. Return zero bytes to decline another read. Return byte 1 to request the default immutable CPU or Core Video copy, or byte 2 followed by a complete picture packet granting another independent immutable read. Keep the dimensions, format, color, sequence and timestamp unchanged. CPU planes and bytes must match. DMA-BUF images must preserve DRM fourcc, frame color and calibration. The capture owner guarantees matching pixels and correct synchronization on native and DMA-BUF copies.

Use only native slots granted at startup. A keyed mutex requires a separate texture. Never save callback views or transfer a borrowed handle. Keep independently owned return descriptors live through handoff. The SDK duplicates DMA-BUF and fence descriptors and pins native owners. An invalid grant or clock, including a backwards timestamp from the clock callback, suspends repeats and logs a warning. The current picture still travels downstream. A later valid capture and grant can resume repetition.

## Encoder qualification

Pass `encoder.start` an object with `provider`, an encoder `config` object, and optionally `require` for a specific backend. A `"callback"` provider uses the same peer and `encoder.*` callbacks as the encoder domain. The `"ffmpeg"` provider requires the `streaming-host-encode` feature. With `host-modules`, FFmpeg also accepts an optional `backends` array and the other [built-in codecs](codecs.md) are available by provider name. For `pyrowave_custom`, the host must answer `encoder.authorize_pyrowave_library` itself during `encoder.start`. Never route it to a capture plugin.

Startup uses a host-managed admission request and returns the selected backend. Read `audit` for the last 128 policy records and `stopped` for request rejection. A local provider failure alone cannot terminate a stream.

- `qualify` consumes the first staged picture and continues polling capture and output until the SDK qualifies a coded picture or the budget expires. Supply only compatible images. The host can inspect first-picture metadata and discard before qualification.
- `qualify.with` lends each candidate to `desktop.enqueue` before submission. Reply with byte 0 to skip, byte 1 to submit the candidate, or byte 2 followed by the replacement picture packet. A malformed reply fails qualification. The SDK checks the deadline again on submission.
- `submit` consumes one staged picture. `poll` checks output independently. `encoder.selected` reports the current backend and `encoder.control` accepts an SDK encoder control.
- After retiring capture and consuming any staged picture, `drain` collects delayed pictures. `encoder.close` drops the encoder.

The output of `qualify`, `qualify.with`, `submit`, `poll` and `drain` is a sequence of records. Each starts with a four-byte unsigned little-endian length followed by that many bytes in the [encoder output format](encoder.md). Zero bytes means no output.

## Scoped worker callbacks

Call `input.init`, `session.init`, `audio.init`, `video.init` or `service.init` before using that layer to start it synchronously with a callback of the same name prefixed by `desktop.`. The callback takes empty input and signals success by returning OK. An existing worker cannot be initialized twice. Lazy starts continue to work without this callback. Background `audio.start` and worker `capture.start` with `init:true` also expose the live provider context.

During these initialization callbacks, `desktop.session.prepare` and `desktop.session.event`, use the [worker services](state.md) on the callback thread to check cancellation, reserve resources, record diagnostics, defer cleanup or launch helpers. The scope ends when the callback returns. Deferred cleanup runs during provider retirement. Synchronous `capture.sample` uses no worker and provides no provider context.

## Sharing a service between threads

Export `desktop.slot` from an idle endpoint with a peer using `streaming_share_v1`. To export `desktop.service`, first start the service worker with `service.init` or a service request. Pass one or both capabilities into `streaming_open_shared_v1` for the desktop domain on each caller thread. An importing endpoint needs no peer for those operations. Each thread owns its own endpoint and timeout. The provider and authorizer remain bound to the exporting peer.

- `desktop.slot` shares a synchronous admission gate for `service.slot`. The caller holds it until the callback returns. A competing caller receives BUSY if the gate stays occupied through its deadline.
- `desktop.service` shares one supervised worker for `service.invoke`, `service.ready` and `service.reserve`. A timed-out invocation keeps the worker busy until its handler returns. A late reply cannot reach another caller. Only `service.reserve` asks for per-request authorization. Grant the capability only to trusted clients allowed to invoke the service directly.
- The two gates are independent. Export only the mode appropriate for the provider's concurrency requirements. Closing an endpoint or calling `layers.close` releases its references. Outstanding shares and other endpoints retain the original provider until their own release.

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


### Startup, dispatch and logging

- `input.start` explicitly starts the standard input worker before the first event. `service.slot` acquires a separate, synchronous SDK service lease and invokes `desktop.service.invoke` directly. The slot deadline bounds acquisition only.
- `video.start` starts an independent video worker. `video.init` also invokes `desktop.video.init` at startup. `video.encode` takes an encoder picture packet, lends that frame to `desktop.video.encode`, and returns encoded bytes or an empty idle result. `video.close` retires the provider and invokes `desktop.video.cleanup` when cleanup is enabled.
- `audio.start` launches `desktop.audio.init` on the background startup path. Poll `audio.ready` until it returns true to claim the live worker. `audio.cancel` marks the attempt cancelled. Continue polling until it reports the terminal startup failure. Another attempt is BUSY while the previous attempt is outstanding. `audio.retire_async` also cancels pending startup. Keep the peer and its resources available until release, including when an initialization finishes late.
- `cleanup.warn` accepts a log-safe JSON reason string for a bounded best-effort diagnostic. `cleanup.enqueue` accepts an SDK Warning and validates it before queueing delivery. Both route the structured warning to `desktop.cleanup.warning`. Successful queueing does not imply that the sink received the record.

## Validation

Run `cargo test --manifest-path abi/Cargo.toml --all-features --locked desktop:: -- --include-ignored` from the SDK root with FFmpeg and libx264 installed. The tests exercise capture recovery, standard and custom qualification, supervision, cancellation and native owner retirement. The native tests use opaque sentinels, so they require no device and do not exercise a GPU driver.

To test registration and unbinding from C on Linux, set `SDK_LIB` to the directory containing the shared library. From the ABI directory run

```sh
cc -std=c11 -Wall -Wextra -Werror -Iinclude src/desktop/lease_test.c -L"$SDK_LIB" -lstreaming_abi -o desktop-test
LD_LIBRARY_PATH="$SDK_LIB" ./desktop-test
```
