# Host HDR effects

Build with `host-modules`. Open `hdr` with `{}` on the thread that owns the device. One endpoint owns one effect at a time. The [encoder](encoder.md) providers manage their own effects. This domain exposes the standalone [TrueHDR adapter](../modules/host/encode-truehdr/src/lib.rs).

Two calls work on every platform without a peer. `use_auto_hdr` takes `{"nvidia":true,"request_auto":false}` and returns a boolean. `windows_tuning` takes the same validated `RtxHdrSettings` as `encoder.mastering_metadata` and returns `parameters`, `luminance_scale` and `sdr_white_nits`. For example, these settings request a 1000-nit target.

```json
{"enabled":true,"sdr_brightness":0,"contrast":0,"saturation":0,"middle_gray":50,"peak_brightness":1000}
```

## Native host requirements

Supply a trusted peer and [bind resources](include/streaming_resources.h) before opening a native effect. Pass only slot names in requests. Keep the peer, device, driver, backing storage and synchronization objects alive through final release. The host decides whether a given stream and source are eligible for conversion. Inspect `hdr.authorize` and return JSON `true` only for an approved operation on the actual resources in its callback views. Rebinding a slot leaves earlier pins intact. Reject untrusted input before it reaches the native boundary.

Use `streaming_view_v1` only inside the invoking callback. Never store a view or transfer it to another thread. Host callbacks must preserve the current context. Return JSON `true` on successful authorization, transfer or fence confirmation. For `hdr.diagnostic`, accept an SDK diagnostic and return empty bytes. A failed diagnostic cannot change an operation's result. All methods marked empty take zero bytes.

## Linux CUDA

`runtime_root` takes empty input and returns the directory resolved from trusted host startup. Only the SDK selects the runtime path. Bind these slots as needed.

| Kind | Registration |
| --- | --- |
| `cuda.context` | Opaque current CUDA context, length zero. Keep it current for every SDK operation including close. |
| `cuda.rgba8`, `cuda.rgb10a2` | Non-overlapping 4-byte-aligned device allocations for packed SDR input and PQ output respectively. Each must span at least width × height × 4 bytes on the same context. |
| `cuda.frame` | Opaque host frame object, length zero. Its owner must pin every external source, destination, wait and release object used by the frame callbacks. |

Call `open_in_current_context` with `context`, `width`, `height` and `settings` for private images. Call `open_with_packed_buffers` with two additional slots as shown below. Both dimensions must be in 16–8192.

```json
{"context":"device","width":1920,"height":1080,"input":"sdr","output":"pq","settings":{"enabled":true,"sdr_brightness":0,"contrast":0,"saturation":0,"middle_gray":50,"peak_brightness":1000}}
```

`hdr.authorize` receives `operation`, `width`, `height` and `settings` (null for waiting and retirement), with views named `context`, optional `input` and `output`, and `frame` when submitting or waiting for one. Confirm that the registered CUDA context is current on this thread before replying.

An open result looks like `{"Ok":{"packed":true,"staging":null}}`. If private images replace rejected packed images, `packed` is false and `staging` carries the SDK warning even if the diagnostic sink failed. Query `uses_packed_buffers` with empty input to get the actual mode. In private mode callbacks must copy between host storage and the effect images. Direct packed mode still requires synchronization.

Pass `{"frame":"current","settings":...}` to one of these methods. Each starts with `hdr.produce` for writing the SDR image. Each transfer receives `width`, `height` and byte `pitch`, plus views named `frame`, `image` and, when present, `stream` of kind `cuda.stream`. The device image kind is `cuda.rgba8` for input and `cuda.rgb10a2` for output. Its extent ends at the last active byte of the final row. Submit GPU work only on the supplied stream during the callback. The SDK and the registered frame owner keep the referenced resources pinned through completion.

| Method | Output callback | Completion |
| --- | --- | --- |
| `process` | `hdr.output` without a stream | Read the settled output synchronously and finish before returning. |
| `process_with_output` | `hdr.consume` | Queue the output copy on the effect stream. The SDK waits before returning. |
| `enqueue_with_release` | `hdr.release` | Queue the copy and signal a completion edge on that same stream. Return true only after submitting the signal. The downstream consumer must wait for it. |

On `{"Ok":{"pending":true}}`, call `is_idle` with empty input before the next frame. It waits on the GPU and releases the frame pin only when it returns true. Downstream consumers need independent ownership of their destination through their own last read. A successful synchronous submission reports `pending:false`. Empty `retire` consumes the effect and returns `{"Ok":null}` on success. Closing a live endpoint attempts the same authorized retirement.

A nonzero C status signals a request or bridge error. Open, submit and retire can also return `{"Err":{"reason":"...","retired":false}}` with a successful C status. A failed frame with unconfirmed retirement retains its owner until `is_idle` confirms completion or retirement succeeds. Failed startup or teardown without a completion proof permanently retains the affected pins and prevents reuse of that endpoint. Never recycle the resources on an unconfirmed result. Call `retire` explicitly to see its result before closing.

## Windows D3D11

Bind the exact COM interfaces with zero length. Use `d3d11.device5` for an ID3D11Device5 and `d3d11.texture2d` for a ready, immutable SDR ID3D11Texture2D on that device. Shared NT handles from the encoder domain are incompatible.

1. Call `windows_open` with `{"device":"gpu","provider":{"Adapter":{"nvidia":true}}}` for SDK adapter selection or `{"device":"gpu","provider":"TrueHdr"}` for the NVIDIA effect. Authorization includes the operation, provider and `device` view.
2. Call `windows_prepare` with `{"source":"sdr","settings":...}`. Authorization includes the operation, settings and `device` and `source` views. On `{"Ready":null}`, the host has accepted the borrowed FP16 scRGB texture in `hdr.scrgb`, view `output` of kind `d3d11.texture2d`. This callback also receives `luminance_scale` and `sdr_white_nits`. A `{"Fallback":"..."}` result gives the SDK reason so the host can explain neutral conversion.
3. Use empty `windows_wait` after every submission, including fallback or failed delivery. The peer receives `hdr.wait` with empty bytes and `device` and `source` views. Confirm that the fence covers all vendor reads and host conversion work. Failure leaves the frame pinned and blocks another submission. Retry the wait before closing.
4. Empty `windows_retire` waits for any pending frame and releases the effect. Closing without confirmation retains the effect and its pins.

## Verification

Run `cargo test --locked --all-features hdr::` from this directory. Linux tests use an isolated [CPU fixture](src/hdr/fixture.c) for driver and vendor symbols. They exercise the SDK loading path, callbacks, failure recovery and lifetime rules. NVIDIA image quality, real device synchronization and Windows conversion require qualification on the corresponding hardware.
