# Encoder domain

Open `encoder` with one context per provider instance. This API is for trusted native callers. It does not register a provider globally, grant access to client media, or make stream admission decisions.

- `{}` with no peer provides configuration and frame checks.
- `{"provider":"ffmpeg"}` with no peer selects the SDK's built-in FFmpeg provider. Build with `--features streaming-host-encode`. Availability depends on the libraries and devices on the target.
- With `--features host-modules`, use `{"provider":"ffmpeg","backends":["software"]}` to restrict FFmpeg to software encoding, including AV1 when available. The [codec guide](codecs.md) lists backend families, native `nvenc`, Windows `amf`, installed `pyrowave` and the startup authorization required by `pyrowave_custom`.
- `{}` with a peer or `{"provider":"callback"}` with a peer installs a foreign `EncoderProvider`. The callback must remain usable through teardown. To fence a shared resource, set `reuse` to `{"AfterRelease":"device-0"}` or `{"Shared":"device-0"}`. The default is `"Independent"`. Use the same key for every route that uses the resource.

Set `diagnostics` to true and supply a peer to receive SDK diagnostics on `encoder.diagnostic` instead of stderr, including for the FFmpeg and worker clients. Return an empty payload. Diagnostic delivery can run on a cleanup thread. Preserve the registration until its final release. A failed diagnostic cannot reverse an already reported operation.

A nonzero C status indicates a bridge or request error. The payload on success can contain a provider-local error. In the table below, **result** means `{"Ok":value}` or `{"Err":{"kind":"Unavailable","reason":"Device busy","requirement":null,"audit_id":null}}`. See [EncoderError](../host/src/encoder/error.rs) for the remaining kinds. Keep diagnostic fields free of user content. The host decides how to respond to failures.

## Control plane

Use JSON for control messages. The [SDK encoder types](../host/src/encoder.rs) define spelling, units and optional fields. For example, call `config` with

```json
{"codec":"H264","width":128,"height":96,"frame_rate":{"numerator":60,"denominator":1},"bitrate_bps":2000000,"input":{"Cpu":"Rgba8"}}
```

Use the resulting config object in a route of the form `{"candidate":"software","config":...}`.

| Method | Input | Output |
| --- | --- | --- |
| `valid_backend_id`, `valid_preference` | JSON string | Boolean |
| `config` | Fields shown above | Full EncoderConfig with SDK defaults |
| `validate` | EncoderConfig | Result containing null |
| `rtx_hdr` | Tuning object with tagged values such as `{"rtx_hdr":{"Bool":true}}` | Result containing RtxHdrSettings |
| `write_tuning` | Pair of RtxHdrSettings and existing tuning object | Updated tuning object |
| `validated_error` | EncoderError | Error with bounded single-line diagnostics |
| `warning`, `warn` | Object with `error`, `operation`, `warning`, `outcome`, optional `action` | SDK warning record. Only `warn` emits it. The default action is `FailOperation` |
| `check_control_reply` | Control completion | Checked control completion |
| `drm_pq` | 32 raw DRM metadata bytes on Linux or FreeBSD | HdrMetadata or null |
| `plane_bytes` | One binary plane index byte followed by an input packet | CPU plane span from first to last active byte including internal row padding |
| `mastering_metadata` | RtxHdrSettings | HdrMetadata |
| `validate_frame` | Input packet below | Array of kind, dimensions, sequence, timestamp_ns, color |
| `retain` | Native frame packet | Endpoint-local lease ID for storage and synchronization only |
| `retain_cv_pixel_buffer` | Ready Core Video packet | Endpoint-local ID for independent reads on macOS |
| `submit_retained` | Core Video image ID | Same completion as `submit` |
| `release` | Lease ID from either retain operation | null |
| `enumerate` | Empty | Result containing EncoderCandidate array |
| `resource_reuse` | Route | Reuse declaration |
| `probe`, `open` | Route | Result containing null |
| `submit` | Input packet | Completion containing a boolean result |
| `output_due` | Empty | Result containing a readiness hint |
| `readiness` | Empty | Boolean SDK readiness hint, disabled after a failed query |
| `control` | EncoderControl, e.g. `"RequestKeyframe"` | Completion containing result of `"Applied"`, `"Unsupported"` or `"Reopen"` |
| `poll`, `drain` | Empty | Output packet |
| `cleanup` | Empty | null |

Empty means zero input bytes. The peer implements `encoder.enumerate`, `encoder.probe`, `encoder.open`, `encoder.submit`, `encoder.output_due`, `encoder.control`, `encoder.poll`, `encoder.drain` and `encoder.cleanup`. Provider callbacks receive JSON `null` for an empty request. [The worker example](src/encoder/worker_roundtrip.py) converts that value back to zero bytes when forwarding to another endpoint. The remaining payloads use the formats in the table. The cleanup callback returns a **result** containing null.

Cleanup runs once per probe or open attempt that reached the provider, including partial initialization. The endpoint runs cleanup on close if the host has not already called it. Cleanup failure is warning-only and prevents further acquisition of a fenced resource in this process.

For `submit` and `control`, report a [Completion](../host/src/outcome.rs) such as `{"result":{"Ok":true},"decision":{"disposition":"Fulfilled"}}`. Use a changed decision with an explanation when falling back, degrading, or failing. For example,

```json
{"result":{"Ok":"Reopen"},"decision":{"disposition":{"Changed":"Degrade"},"explanation":{"operation":"encoder.control","action":"Degrade","warning":"Encoder requires replacement","reason":"The current backend cannot change bitrate in place","outcome":"The current configuration remains active.","audit_id":null}}}
```

## Media packets

Each packet starts with a single UTF-8 JSON line of at most 8192 bytes, then LF, then the binary payload. Supply integers at full precision. One CPU header is

```json
{"Cpu":{"width":128,"height":96,"format":"Rgba8","sequence":7,"timestamp_ns":125,"color":null,"planes":[{"offset":0,"stride":512}]}}
```

Append the plane bytes after LF. CPU bytes are copied into the SDK-owned frame. Linux and FreeBSD also support `DmaBuf` with `width`, `height`, `sequence`, `timestamp_ns`, `fourcc`, `modifier`, `color` and one to four planes. Each plane has `fd`, optional `acquire_fence`, `pitch` and `offset`. Color is `"Unknown"`, `"Srgb"` or `{"Bt2020Pq":[...32 bytes...]}`. Append an optional [GammaLut](../host/src/stream/dmabuf.rs) in its little-endian byte format. The bridge duplicates file descriptors. A callback borrows those duplicates until return and must duplicate them again before retaining for asynchronous use. The importer must validate the actual resource, observe synchronization fences and pin storage through the last read. The [resource API](include/streaming_resources.h) also lends `pixels` of kind `bytes` for CPU callbacks. For DMA-BUF it lends `plane0` through `plane3` of kind `dmabuf.fd` and optional `fence0` through `fence3` of kind `sync.fd`. Their view addresses encode descriptor plus one so descriptor zero is representable. Never treat an FD view as a pointer.

### Native images

Bind live resources with `streaming_bind_v1` on the idle endpoint. Native packets refer to the caller's slot names. The image format is the SDK's tagged NativeFormat. For example, register a shared NT texture named `screen` of kind `d3d11.texture` and a shared NT fence named `ready` of kind `d3d11.fence`, each with length zero. A packet then has the following line followed by LF and **no** inline pixels.

```json
{"Native":{"width":128,"height":96,"format":{"D3d11Texture":"Rgba8"},"sequence":7,"timestamp_ns":125,"color":null,"subresource_index":0,"resource":"screen","synchronization":{"WindowsFence":{"resource":"ready","value":99}}}}
```

For D3D11, `synchronization` can also be `"Ready"` or `{"WindowsKeyedMutex":{"acquire_key":0,"release_key":1}}`. Use an OS-validated shared NT handle for the selected adapter. The resource owner must keep the texture, its generation and the fence valid until final release. Before reading, the importer must wait for the indicated fence value or acquire the keyed mutex. Release a keyed mutex with the specified key only after reads finish. Ready means all writes finished before handoff.

On macOS, register `cv.pixel_buffer` with the address of a live, immutable, thread-transferable CVPixelBufferRef and length zero. Use `{"CvPixelBuffer":"Bgra8"}` with the actual pixel format, subresource zero and `"Ready"`. The owner must retain the reference and exclude writes and recycling through final release on any thread. The bridge cannot validate a raw platform object. Only trusted embedding code may populate slots.

For `encoder.submit`, the callback's metadata names the image `texture` and optional fence `fence`. Use `streaming_view_v1` with those names and the exact kind. Read, synchronize and finish using them on that invocation before returning. They cannot be stored or used for a later operation. Slot replacement and unbinding leave already acquired SDK owners pinned. The separate `retain` operation pins ownership only. It never authorizes further use of a callback view. Only `retain_cv_pixel_buffer` supports independent reads via `submit_retained`. Release explicit pins by ID or close the endpoint. Reusing a sequence already in flight is rejected. Native handles cannot be sent over the Linux worker protocol.

### Delivery

A true submit result accepts the frame. False means busy and the caller can retry the original. Provide a unique sequence for each outstanding frame, up to 256 at once. Poll for coded output. A readiness hint failure does not prevent polling. Calling drain closes intake. Keep draining until completion or failure, with a host-defined deadline.

An output packet uses one of these headers followed by LF. Only `Output` carries binary data, the complete coded access unit.

- `{"Output":{"sequence":7,"timestamp_ns":125,"keyframe":true,"after_reference_invalidation":false,"pyrowave":null}}`
- `"Pending"` when no output is available yet
- `"Complete"` only after drain has returned all accepted output
- `{"Err":...}` as in the result format

Retire a session on a failed output operation or an ambiguous submission. Check warnings on changed settings and continue only within the host's policy.

## Per-picture quality regions

The `submit` and broker `encoder.submit` methods also accept a wrapped
metadata line. Use `{"frame": PICTURE, "regions": [{"x":0,"y":0,"width":16,"height":16,"qp_delta":-4}]}`
with the existing picture object in `frame`, followed by the unchanged binary
body. Both `validate_frame` and `worker_validate_frame` check the optional
wrapper before returning their usual result. There can be up to 16
nonempty in-bounds rectangles with QP changes
from −12 through +12. Send an ordinary packet for no regions. The hints
apply to that submission only. Include them again when retrying a busy frame.

A foreign provider opens with `"regions":true` to receive the wrapper when
hints are present. Without opt-in it receives the existing packet. Signed
workers negotiate `streaming.encoder/1.6` for regions. Earlier minor versions
retain their old message format. A valid hint can still be ignored by the
selected encoder. See the [software example](../host/examples/isolated-x264/README.md)
for an implementation and a decoded-picture comparison.

## Linux and Windows x64 worker protocol

For an isolated provider executable, use `worker_publish` on a callback or built-in provider endpoint before starting an instance. This consumes the provider and serves the existing SDK worker protocol on the private stdio and media channels until EOF. Only run this in the dedicated worker launched by the trusted host. The SDK requires the host-supplied encoder channel. It does not create permissions or launch a worker here.

On Windows x64 the trusted host uses the signed `broker` encoder route.
The dedicated CPU-only channel supports owned frame bytes and coded output.
It never accepts caller-supplied handles, native surfaces or descriptors.

On Linux the trusted host can also open a separate `encoder` endpoint with `{"provider":"worker","channels":{"control_fd":12,"media_fd":13,"timeout_ms":2000}}`. Supply two dedicated, connected Unix stream sockets for an already approved worker. The bridge duplicates descriptors, changes socket options, reads and validates the initial descriptor under the timeout and owns subsequent I/O. On handshake failure discard both channels. Do not pass descriptors supplied by an untrusted caller.

- `descriptor` returns the verified protocol descriptor. Use `enumerate`, `probe`, `open`, `submit`, `control`, `poll`, `output_due`, `drain` as above. `output_due` returns the last combined poll hint when supported. The trusted host still checks delivered codec data and timing.
- After a successful probe call `handoff` if supported and require `{"Ok":null}` before reusing the worker. Otherwise retire it and open a fresh one. `shutdown`, `cleanup` and endpoint destruction close both channels. The host still owns process supervision and retirement. I/O failures retire the connection.
- On the separate validation endpoint, `worker_descriptor` accepts the descriptor and returns a boolean for startup handoff support after validation. `worker_validate_frame` accepts a media packet and checks additional worker limits, returning a result containing null.

## Linux qualification

Run from the ABI crate with FFmpeg and libx264 available. The [lease fixture](src/encoder/lease_test.c) uses opaque sentinel values to verify D3D11 slot ownership, fence transport and callback boundaries without a GPU driver. When building that fixture on macOS, add `-framework CoreFoundation -framework CoreVideo` to exercise a real CVPixelBuffer. The Python test compares direct and callback-backed encoders in separate worker processes. The [C test](src/encoder/roundtrip.c) requests H.264, checks timing and keyframe status, then emits one access unit. Decoding should yield 49,152 bytes of RGBA.

```sh
cargo build --features streaming-host-encode
cc -std=c11 -Iinclude src/encoder/lease_test.c -Ltarget/debug -lstreaming_abi -Wl,-rpath,"$PWD/target/debug" -o target/encoder-leases
target/encoder-leases
cc -std=c11 -Iinclude src/encoder/roundtrip.c -Ltarget/debug -lstreaming_abi -Wl,-rpath,"$PWD/target/debug" -o target/encoder-test
target/encoder-test | ffmpeg -v error -f h264 -i - -frames:v 1 -pix_fmt rgba -f rawvideo - | wc -c
python3 src/encoder/worker_roundtrip.py target/debug/libstreaming_abi.so | ffmpeg -v error -f h264 -i - -frames:v 1 -pix_fmt rgba -f rawvideo - | wc -c
cargo test --features streaming-host-encode encoder::tests -- --include-ignored
```
