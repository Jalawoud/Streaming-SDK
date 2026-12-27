# Native client providers

Use the `native` domain with the `managers` feature. The trusted application owns each handle and calls it on the thread that created it. The host provides an ID, version and optionally private data and bundled package directories.

```json
{"id":"org.example.viewer","version":"1.0.0","private_data":"/private/viewer","bundled_plugins":"/opt/viewer/core-plugins"}
```

The SDK validates and resolves paths through the existing client manager. Never forward untrusted configuration, native package paths or callbacks. Before any library load, the application's `native.authorize` callback receives JSON containing `id`, `version`, `bundled_plugins` and `contract`. A null directory means the platform default. Return JSON `true` only when the host trusts the entire immutable package for this operation, including selected overrides and dependencies. Missing callbacks and other replies fail closed. This check is a host decision. Native library initialization and callbacks run with all the application's privileges. The SDK's ABI checks happen after the loader runs.

Calls use UTF-8 JSON unless marked raw. Only one media session and one pacing stack can be held per endpoint. Drop the endpoint to release both. A pacing stack is exclusive across the process.

| Method | Input | Result |
| --- | --- | --- |
| layout | Contract such as `"video-filter/1"` | Native file layout and wrapping options |
| selected | Contract | Provider count, without executing the providers |
| arrange | Contract | Ordered provider metadata and claim chains |
| generated | Frame metadata | True for a locally generated frame |
| check_media | Empty | Preflight all selected providers, authorized with contract `check_media` |
| media.open | Session object | Provider count, including zero for an empty selection |
| media.active | Empty | Enabled indices |
| media.claim | `[claim,position]` | Index or null |
| media.disable | Index | True if all claims still have providers |
| media.reset, media.close | Empty | Reset the session or close it |
| media.metadata | Frame metadata | Set metadata for subsequent filter and decoder input |
| media.validate | Byte count | Validate planar filter layout |
| media.filter | Raw frame | Filtered bytes, including any enabled signed operation |
| media.send, media.keyframe | Raw coded access unit | Send an ordinary or IDR unit to the decoder |
| media.receive | Empty | Raw JSON metadata, LF and planar pixels, or zero bytes when drained |
| media.controllers | Empty | Array of up to sixteen controller readings |
| media.desktop | Focused event | Array of reports or null to delegate |
| media.audio | Raw interleaved signed 16-bit little-endian PCM | True if queued, false if dropped |
| media.feedback | `[index,now_us]` | `[low,high,duration_ms]` or null |

Open video with e.g. `{"contract":"video-filter/1","width":1280,"height":720,"fps":60,"format":1}`. Decoder uses `video-decode/1`. Both accept optional session flags from [media_provider.h](../client/include/media_provider.h). Dimensions are limited to 8192 pixels per axis. Filter frames require exact planar sizes. Decoder inputs are single units up to 64 MiB. For `audio-output/1` specify `channels` (1–8) and `rate` (8000–384000 Hz), with batches up to 16 MiB. For `controller-source/1` or `desktop-input/1`, specify the contract alone. Desktop fields follow [desktop_provider.h](../client/include/desktop_provider.h), with nonzero width and height. Events go to the head of input.keys, input.mouse or input.touch. The application owns keyboard focus, shortcuts and held-state release.

Metadata uses [M7FrameMeta](../client/include/frame_timing.h) field names. Omitted fields default to zero. Never replay a failed filter operation on the same frame. Reset or close the session if the provider cannot recover.

## Presentation policy

Use `pacing.load` with no input to select `video-pacing/1`. Read `pacing.status` for running providers, proposal support and open state. Pass twelve signed integers to `pacing.open` in an array. The first six are fps, refresh, adaptive, scheduled, vsync and fixed options. The remaining six are the player's settings array. One example is `[60,120,1,1,1,0,1,1000,9950,120,500,1]`. Use `pacing.close` to release the policy or `pacing.unload` to release the policy and stack together.

The methods below have the `pacing.` prefix. Pass arguments in the order from [pacing_provider.h](../client/include/pacing_provider.h), excluding the opaque policy and output pointers. Numeric arguments and results use arrays of unsigned integers. A missing optional callback or unavailable score returns UNSUPPORTED.

| Method | Input | Result |
| --- | --- | --- |
| plan | `[metadata,[decoded_us,now_us]]` | `[deadline_us,latched]` |
| propose | `[metadata,[decoded_us,now_us,flags,target_us,source_period_us,intended_rtp]]` | Same as plan |
| reset, disjoint | Empty | Empty array |
| prepared, commit, feedback, displayed | 2, 5, 5, 3 arguments respectively | Empty array |
| gpu_service, timed_ready | 3 or 5 arguments respectively | Empty array |
| timed_slot, intended_interval, repair_needed | Empty | One-element array |
| queue_horizon | `[now_us]` | One-element array |
| snapshot | `[now_us,effective]` | M7PolicyStats fields in header order, optionally applying effective_plan |
| score | `[now_us]` | M7PacingScore fields in header order |
| capture_stats | `[now_us]` | M7CaptureStats followed by window-valid flag and M7CaptureWindow |

See [policy_stats.h](../client/include/policy_stats.h) for layouts. The application still owns final frame admission and timing. The byte API copies frames. For borrowed device and window resources, raw callback tables, per-key desktop dispatch and asynchronous graph drawing, use the existing [native C API](../client/include/plugin_manager.h).
