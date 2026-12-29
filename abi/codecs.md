# Built-in host codecs

For [local conversions](README.md#local-host-conversions), build with
`--no-default-features --features host-api,host-values` and open `codecs`
with `{}`. Only the [framing and size queries](#query-codecs) are available.
`av1_access_unit_is_framed` checks supplied bytes. On Linux,
`pyrowave.supports_dmabuf_size` checks dimensions without importing a buffer.
This path cannot locate a library, choose an adapter or export an updater.

## Native codecs

Build with `--features host-modules`. The trusted host chooses providers on
[encoder](encoder.md) and uses `codecs` for framing, library lookup, adapter
resolution and update metadata. Keep both handles inside the host. Use only
trusted settings for adapter names, tuning, startup libraries and update sources.

## Choose an encoder

Supply the provider on **encoder** open. Use `enumerate` for potential candidates,
then `probe` with the exact route. A candidate can be listed even when its driver
or runtime is unavailable. Probe and open failures are local to the attempt.
The host decides which compatible candidate to try next.

| Provider | Candidate and availability |
| --- | --- |
| `ffmpeg` | SDK platform families. Optional `backends` limits inventory, probes and opens. |
| `nvenc` | `nvenc` on 64-bit Linux and Windows, using the native NVIDIA provider. |
| `amf` | `amdvce_experimental` on Windows, using native AMD D3D11. |
| `pyrowave` | `pyrowave` on Linux and Windows, using the installed SDK runtime. |
| `pyrowave_custom` | Same candidate with a library authorized by the trusted startup callback below. |

For software AV1, open `encoder` with `{"provider":"ffmpeg","backends":["software"]}`.
Check for `"Av1"` in the candidate's codecs. With FFmpeg and libsvtav1 available,
call `config` with this object.

```json
{"codec":"Av1","width":320,"height":240,"frame_rate":{"numerator":60,"denominator":1},"bitrate_bps":4000000,"input":{"Cpu":"Bgra8"}}
```

Use the result as `config` alongside `"candidate":"software"` for `probe` and
`open`. Follow the [encoder media protocol](encoder.md#media-packets) for input,
polling and cleanup. AV1 output may be delayed. On shutdown, drain until
completion or failure within the host deadline. Only call `cleanup` after saving
the output. Closing the handle also retires the active session.
The software AV1 route reports `Unsupported` with an explanation for
`RequestKeyframe`. Check the control result before assuming a refresh.

The configured dimensions describe the encoded output. FFmpeg can fit a
different CPU capture size. GPU routes may also scale, subject to the actual
provider converter, import and synchronization checks. On Linux PyroWave
accepts DMA-BUF capture at the output size or a larger size with the exact
output aspect ratio. Callback and broker sessions require matching dimensions.

Omitting `backends` keeps all SDK families in SDK order. An empty array selects
none. Duplicates have no effect. Unknown names and filters on other providers
are invalid. The SDK decides which of these families are available locally.

| Platform | FFmpeg backend names alongside `software` |
| --- | --- |
| Linux | `nvenc_legacy`, `vulkan`, `vaapi` |
| FreeBSD | `nvenc` (also accepts `nvenc_legacy`), `vulkan`, `vaapi` |
| Windows | `quicksync`, `amdvce_ffmpeg`, `mediafoundation` |
| macOS | `videotoolbox` |
| Android | `mediacodec` |

### PyroWave startup

Prefer `pyrowave` for the SDK's installed runtime. The SDK checks the trusted
`STREAMING_PYROWAVE_LIBRARY` setting or its platform installation location.
A missing runtime remains visible as a provider error at probe or open.

For a separate trusted startup location, open `encoder` with
`{"provider":"pyrowave_custom"}` and a peer. It receives
`encoder.authorize_pyrowave_library` during endpoint creation with
`{"api":"1.0.0","action":"load_native_library"}`. Reply with
`{"allow_load":"/absolute/trusted/library"}` only for an application-approved
native dependency. The authorization applies to this provider's later probes
and sessions, including publication in an authorized worker. Protect the
library and its directory from replacement throughout that lifetime. The
provider checks the native API at load. Never copy a requester-supplied path
into this callback.

Decline with `{"deny":{"reason":"Library disabled by host policy","audit_id":42}}`.
The open error preserves the audit ID and the SDK-validated reason.
Missing or malformed authorization fails closed. Neither endpoint accepts a
library path in its configuration. To receive provider diagnostics on the same
peer, set `diagnostics` to true and handle `encoder.diagnostic` through retirement.

Use codec `"PyroWave"` and fill the returned configuration's `pyrowave` field
from the negotiated [PyroWaveConfig](../host/src/encoder.rs). Preserve the wire
rate, framing, header sizes and peer limits. A missing or invalid negotiation
fails validation before the provider runs.

## Query codecs

Open **codecs** with `{}`. Methods marked empty require zero input bytes.

| Method | Input | Output |
| --- | --- | --- |
| `av1_access_unit_is_framed` | One byte, zero for ordinary framing or one for keyframe recovery, followed by raw AV1 OBUs | Boolean. A keyframe requires the sequence header before the picture. This checks framing only. |
| `pyrowave.supports_dmabuf_size` | `{"capture":[3840,2160],"output":[1920,1080]}` | Linux boolean checking size and aspect ratio. The actual DMA-BUF still requires a provider probe. |
| `pyrowave.installed_library` | Empty | `{"Ok":"..."}` with the resolved local path or `{"Err":"..."}` with the SDK explanation. Does not load the library. Keep the path private. |
| `update_module` | Empty | Descriptor with `id`, `target`, `contract`, `bundled`, byte `limit` and `validate`, or null if this build lacks the Linux FFmpeg module. |
| `windows_adapter.resolve` | Empty | Windows only. Returns `{"Ok":"dxgi:00000001:00000002"}`, `{"Ok":null}` for no preference or an `Err` containing `kind`, `reason` and `evidence_incomplete`. |

On Windows, supply a trusted `codecs` peer for adapter resolution. The
`codecs.windows_adapter.settings` callback takes empty input and returns
the saved preferences, for example `{"name":"dxgi:1:2","pnp_id":null}`.
Handle `codecs.diagnostic` with an empty reply. A failed inventory lookup can
leave evidence incomplete. Keep that distinction when deciding whether to retry.

When the module is available, export `host.video.encoder` with `streaming_share_v1`
and open [updates](updates.md) with `{}` and the shared owner. The grant carries
the built-in descriptor and validator independently of the `codecs` handle.
Use `"app":"host"` for scheduler operations. The grant allows inventory and
update operations under the application's pins. It gives no raw package access.
Release the owner after opening the consumer.

## Verify the software path

From the ABI directory, run the [round-trip test](src/codecs/roundtrip.py)
with the path to a built library, for example
`python3 src/codecs/roundtrip.py target/debug/libstreaming_abi.so`.
This requires `ffmpeg` and the libx264, libx265 and libsvtav1 encoders.
The test submits a 640×480 two-color frame through the Python binding and
C ABI, then independently decodes H.264, HEVC and AV1 and checks the 320×240
image dimensions and colors. It needs no GPU.
