# Encoder domain

Open `encoder` with one context per provider instance. This API is for trusted native callers. It does not register a provider globally, grant access to client media, or make stream admission decisions.

- `{}` with no peer provides configuration and frame checks.
- `{"provider":"ffmpeg"}` with no peer selects the SDK's built-in FFmpeg provider. Build with `--features vibeshine-encode`. Availability depends on the libraries and devices on the target.
- `{}` with a peer or `{"provider":"callback"}` with a peer installs a foreign `EncoderProvider`. The callback must remain usable through teardown. To fence a shared resource, set `reuse` to `{"AfterRelease":"device-0"}` or `{"Shared":"device-0"}`. The default is `"Independent"`. Use the same key for every route that uses the resource.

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
| `check_control_reply` | Control completion | Checked control completion |
| `drm_pq` | 32 raw DRM metadata bytes on Linux or FreeBSD | HdrMetadata or null |
| `plane_bytes` | One binary plane index byte followed by an input packet | CPU plane span from first to last active byte including internal row padding |
| `mastering_metadata` | RtxHdrSettings | HdrMetadata |
| `validate_frame` | Input packet below | Array of kind, dimensions, sequence, timestamp_ns, color |
| `enumerate` | null | Result containing EncoderCandidate array |
| `resource_reuse` | Route | Reuse declaration |
| `probe`, `open` | Route | Result containing null |
| `submit` | Input packet | Completion containing a boolean result |
| `output_due` | null | Result containing a readiness hint |
| `readiness` | null | Boolean SDK readiness hint, disabled after a failed query |
| `control` | EncoderControl, e.g. `"RequestKeyframe"` | Completion containing result of `"Applied"`, `"Unsupported"` or `"Reopen"` |
| `poll`, `drain` | null | Output packet |
| `cleanup` | null | null |

The peer implements `encoder.enumerate`, `encoder.probe`, `encoder.open`, `encoder.submit`, `encoder.output_due`, `encoder.control`, `encoder.poll`, `encoder.drain` using the corresponding request and reply above. The peer also receives `encoder.cleanup` with null and returns a **result** containing null. Cleanup runs once per probe or open attempt that reached the provider, including partial initialization. The endpoint runs cleanup on close if the host has not already called it. Cleanup failure is warning-only and prevents further acquisition of a fenced resource in this process.

For `submit` and `control`, report a [Completion](../host/src/outcome.rs) such as `{"result":{"Ok":true},"decision":{"disposition":"Fulfilled"}}`. Use a changed decision with an explanation when falling back, degrading, or failing. For example,

```json
{"result":{"Ok":"Reopen"},"decision":{"disposition":{"Changed":"Degrade"},"explanation":{"operation":"encoder.control","action":"Degrade","warning":"Encoder requires replacement","reason":"The current backend cannot change bitrate in place","outcome":"The current configuration remains active.","audit_id":null}}}
```

## Media packets

Each packet starts with a single UTF-8 JSON line of at most 8192 bytes, then LF, then the binary payload. Supply integers at full precision. One CPU header is

```json
{"Cpu":{"width":128,"height":96,"format":"Rgba8","sequence":7,"timestamp_ns":125,"color":null,"planes":[{"offset":0,"stride":512}]}}
```

Append the plane bytes after LF. CPU bytes are copied into the SDK-owned frame. Linux and FreeBSD also support `DmaBuf` with `width`, `height`, `sequence`, `timestamp_ns`, `fourcc`, `modifier`, `color` and one to four planes. Each plane has `fd`, optional `acquire_fence`, `pitch` and `offset`. Color is `"Unknown"`, `"Srgb"` or `{"Bt2020Pq":[...32 bytes...]}`. Append an optional [GammaLut](../host/src/stream/dmabuf.rs) in its little-endian byte format. The bridge duplicates file descriptors. A callback borrows those duplicates until return and must duplicate them again before retaining for asynchronous use. The importer must validate the actual resource, observe synchronization fences and pin storage through the last read. Native D3D11 and Core Video frame import are outside this packet format.

A true submit result accepts the frame. False means busy and the caller can retry the original. Provide a unique sequence for each outstanding frame, up to 256 at once. Poll for coded output. A readiness hint failure does not prevent polling. Calling drain closes intake. Keep draining until completion or failure, with a host-defined deadline.

An output packet uses one of these headers followed by LF. Only `Output` carries binary data, the complete coded access unit.

- `{"Output":{"sequence":7,"timestamp_ns":125,"keyframe":true,"after_reference_invalidation":false,"pyrowave":null}}`
- `"Pending"` when no output is available yet
- `"Complete"` only after drain has returned all accepted output
- `{"Err":...}` as in the result format

Retire a session on a failed output operation or an ambiguous submission. Check warnings on changed settings and continue only within the host's policy.

## Linux worker protocol

For an isolated provider executable, use `worker_publish` on a callback or FFmpeg endpoint before starting an instance. This consumes the provider and serves the existing SDK worker protocol on the private stdio and media channels until EOF. Only run this in the dedicated worker launched by the trusted host. The SDK requires the host-supplied encoder channel. It does not create permissions or launch a worker here.

The trusted host opens a separate `encoder` endpoint with `{"provider":"worker","channels":{"control_fd":12,"media_fd":13,"timeout_ms":2000}}`. Supply two dedicated, connected Unix stream sockets for an already approved worker. The bridge duplicates descriptors, changes socket options, reads and validates the initial descriptor under the timeout and owns subsequent I/O. On handshake failure discard both channels. Do not pass descriptors supplied by an untrusted caller.

- `descriptor` returns the verified protocol descriptor. Use `enumerate`, `probe`, `open`, `submit`, `control`, `poll`, `output_due`, `drain` as above. `output_due` returns the last combined poll hint when supported. The trusted host still checks delivered codec data and timing.
- After a successful probe call `handoff` if supported and require `{"Ok":null}` before reusing the worker. Otherwise retire it and open a fresh one. `shutdown`, `cleanup` and endpoint destruction close both channels. The host still owns process supervision and retirement. I/O failures retire the connection.
- On the separate validation endpoint, `worker_descriptor` accepts the descriptor and returns a boolean for startup handoff support after validation. `worker_validate_frame` accepts a media packet and checks additional worker limits, returning a result containing null.

## Linux qualification

Run from the ABI crate with FFmpeg and libx264 available. The [C test](src/encoder/roundtrip.c) requests H.264, checks timing and keyframe status, then emits one access unit. Decoding should yield 49,152 bytes of RGBA.

```sh
cargo build --features vibeshine-encode
cc -std=c11 -Iinclude src/encoder/roundtrip.c -Ltarget/debug -lstreaming_abi -Wl,-rpath,"$PWD/target/debug" -o target/encoder-test
target/encoder-test | ffmpeg -v error -f h264 -i - -frames:v 1 -pix_fmt rgba -f rawvideo - | wc -c
python3 src/encoder/worker_roundtrip.py target/debug/libstreaming_abi.so | ffmpeg -v error -f h264 -i - -frames:v 1 -pix_fmt rgba -f rawvideo - | wc -c
cargo test --features vibeshine-encode encoder::tests -- --include-ignored
```
