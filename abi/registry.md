# Host encoder registry

Open one `registry` endpoint per admission in trusted host code. The host owns registration, selection, request binding and the transition to an active session. Give plugins only their scoped callbacks. A standalone registry records terminal decisions for the embedding host. A registry bound to [admission](admission.md) uses that host's existing recorder and enforcement path.

```json
{"providers":["local"],"configured":["approved"],"ffmpeg":true,"order":["approved/fast","ffmpeg/software"],"ceiling_bps":12000000}
```

Every property is optional. The default registry has no providers. The built-in FFmpeg provider requires the `streaming-host-encode` feature. Only supply verified configured package IDs in `configured` so the host SDK can share their discovery budgets. The trusted ceiling applies to live controls and FFmpeg startup. To apply the startup cap to a different registered provider, set `ceiling_provider` alongside `ceiling_bps`. Unlisted backends remain ahead of ordered entries. Set `pending_alternative` to true if the host is still considering a different input representation during admission.

Use a thread-safe peer for all registered callback providers. The provider named `local` receives `registry.local.encoder.enumerate`, `registry.local.encoder.probe` and the other [encoder callbacks](encoder.md) with the same request and reply bytes. The SDK runs these on worker threads and serializes exclusive resource reuse by provider ID across registry instances. Close initiates bounded retirement. Keep callback state available until the final release.

With `host-modules`, use `codecs` to register [built-in codecs](codecs.md) directly. For example, this configuration registers native NVENC, installed PyroWave and software-only FFmpeg on 64-bit Linux or Windows.

```json
{"codecs":[{"provider":"nvenc"},{"provider":"pyrowave"},{"provider":"ffmpeg","backends":["software"]}]}
```

Each provider name is its registration ID. Use a qualified selection such as `nvenc/nvenc` or `ffmpeg/software`. All registration IDs must be unique, including those in `providers`, `configured`, `builtins` and the existing `ffmpeg:true` shortcut. Only FFmpeg accepts `backends`. For `pyrowave_custom`, route `encoder.authorize_pyrowave_library` directly to the trusted host during registry creation. Never forward this callback to a plugin.

## Bind an existing admission

Use `"admission":"shared"` to require host authority. Without an explicit mode the registry uses supplied grants or creates a private host when no grants are present. `"admission":"private"` refuses all admission grants. The serial numbers in replies are observations. They cannot authorize work.

1. Open a request in `admission` with the trusted peer. Export `request` with `streaming_share_v1`.
2. For later activation, export `admission_host` from that request. Use it with `streaming_open_shared_v1` to open another `admission` endpoint with `{"session":true}` and no replacement peer. Export `active_session` from the new endpoint. Its `session` grant separately allows withdrawal and settlement.
3. Use `streaming_open_shared_v1` to open `registry` with the request and optional active session. A different admission host, unrelated grant or registry `deadline_ms` override fails the open. Release the exported handles after opening. The registry retains the services.
4. `start` takes the request once. Repeated exports compete for that same target. A retry on this registry reuses it. `activate` takes the session once and requires an empty input. Without the session grant, activation fails. Neither operation creates private authority on failure.

For governed RTSP, export `exchange` in place of `request` before serving the next connection. A plugin-bound admission configured with `"session":true` can supply both `exchange` and `active_session`. Start from the host's `admission.prepare` callback after a successful `begin`. The first attempt alone supplies the SDK target. Retirement, replacement, refusal and preparation exit stop work on that target. The writer owns refusal and deadline assessment. Only a successfully written reply for this attempt permits `activate`. For example, call it from `admission.written` after requesting `after_write`.

After withdrawal or settlement, no new session work or pending media is returned. Keep the original admission journal and callbacks available through the last worker release. Read `enforcement` to inspect an action and any `delivered` flag. An original callback can already have applied that action. A governed refusal belongs to the RTSP writer and produces no registry enforcement callback.

Run `python3 src/registry/managed.py /path/to/libstreaming_abi.so` from `abi` to exercise this flow with software H.264, repeated grants, a shared withdrawal and the original host callback. This requires `host-modules` and FFmpeg with libx264. Append `--loopback` to check RTSP success and refusal on temporary local sockets with a plaintext test codec.

## Selection and lifetime

Call `qualifies_offer` or `start` with a JSON object containing `config` from the encoder domain and optional `selection`. Supported selections are `"Auto"`, `{"Require":"ffmpeg/software"}`, `{"Prefer":"fast"}` and `{"PreferExcluding":{"preferred":"fast","excluded":["local/slow"]}}`. Only when the host cannot verify the configured adapter, set `adapter_inventory_incomplete` to a boolean indicating whether the inventory is incomplete.

- `qualifies_offer` checks the profile before admission and returns a boolean. It never creates an enforcement target.
- `start` performs discovery, qualification, fallback and startup, binds the request and returns its numeric ID. An unresolved retry keeps the same request. Inspect `audit` and `enforcement` on failure.
- `activate` transitions once to the host-managed session and returns its new numeric ID. Call only after admission. `selected` returns a qualified backend name. `ensure_available` retries recovery and returns the SDK recovery route.
- `audit` returns decision summaries in order, up to 256 for a private registry or the admission host's configured capacity for a shared registry. The shared journal includes other decisions on the same host. `enforcement` returns null or a receipt with target, phase, reason and audit ID. Once enforced, further work on the handle is refused. An individual failed encoder operation alone cannot authorize a refusal.
- `control` accepts an encoder control and returns a completion with the reported decision and either an Ok status or an Err string. Endpoint-level errors indicate dispatch or validation failures.
- `encode` takes one [encoder input packet](encoder.md). It and `poll` return zero or more encoded packets. Each packet starts with the unsigned 64-bit little-endian length of the following encoder Output packet, including the metadata line and newline. Empty bytes indicate no ready output.
- `drain` returns one encoder drain packet without a length prefix. Continue until Complete.

For asynchronous work use `request_encode`, `request_output`, `request_drain`, `request_control` or `request_bitrate` (JSON bits per second). One request can be outstanding. A busy submission was never accepted. An accepted request returns null. Poll `finish` until it returns the operation reply or a terminal error. BUSY from `finish` retains the receipt. Bitrate completion reports the effective applied rate or null alongside the provider decision. While waiting you can still read `failure`, `audit` and `enforcement`.

## Host capabilities

Only a trusted embedding host can supply these settings. The peer must route callbacks by name. Provider code must never answer host policy callbacks or choose registration settings. Use only host-owned code for `builtins`, which grants reserved discovery capacity and eligibility for optional host color conversion. Keep packages in `configured` or `providers` even when they expose the same backend ID as a built-in.

| Configuration field | Behavior |
| --- | --- |
| `color_predicate: true` | When a color matrix is present, the SDK sends `registry.color` an object with the qualified `route` and `config`. Return a JSON boolean. An unavailable or invalid response bypasses this optional conversion. |
| `diagnostics: true` | Route SDK diagnostics to `registry.diagnostic` with `owner` and `record`. The return bytes are ignored. A failed delivery cannot change enforcement. |
| `deadline_ms` | Set a private registry's deadline on the host clock at open for trusted preparation assessments. Shared grants retain the original deadline. |
| `hook_factory: true` | Initialize an encoder wrapper on the SDK video thread after route selection. |
| `hook_resources` | Optional object mapping resource slots to `d3d11.texture`, `d3d11.fence` or `cv.pixel_buffer`. Bind before start. Only listed slots can back native hook replacements. The worker pins them until retirement. |

`failure` returns null or the last failed SDK selection's registered reason, audit ID, decision and optional encoder cause. Dispatch and hook setup errors still appear as endpoint errors. `control_status` is the status-only variant of `control`. Prefer `control` when the caller needs the decision and any warning.

`assess_target` accepts the same condition and verified evidence as [admission.assess](admission.md). The SDK uses the already bound request or session. The response contains `audit_id` and `decision` in the same form as the registry audit. Never forward a guest assessment or a client-supplied deadline. Only an issued action in `enforcement` authorizes the corresponding external enforcement step.

## Video hooks

`registry.hooks.open` receives the negotiated encoder configuration. Return a JSON array of up to 32 distinct hook IDs satisfying the encoder ID rules. Names run outermost first. A setup failure aborts this attempt. After a successful or partially completed setup, `registry.hooks.close` receives empty bytes and must return JSON null.

During `registry.hooks.open`, call `streaming_service_v1` to use the video worker's [provider context services](state.md#one-shot-worker-execution) for reservations, diagnostics, helpers and deferred cleanup. Register each acquisition with `worker.defer_cleanup` while setup is active. At teardown, including failed setup, the SDK cancels helpers and unwinds those actions in reverse order through `worker.cleanup` before `registry.hooks.close`. Neither close nor frame processing can reuse setup services.

Each `registry.hook.ID.before` receives the encoder input packet. Native views are valid only within this callback. Return empty bytes to forward, byte 1 followed by a replacement frame to forward that frame, or byte 2 followed by a new result to bypass the remaining chain. Replacement frames must preserve sequence, timestamp, dimensions and kind. Forwarding calls the SDK continuation once.

After forwarding, `registry.hook.ID.after` receives byte 0 followed by the regular length-prefixed output batch on success, or byte 1 alone on failure. Return empty bytes to preserve the result or byte 2 followed by a new result. For a new result, append one JSON SDK Decision, a newline and a batch of units. An empty batch means idle success unless the decision explains a failed operation. A failed decision has no payload. A changed downstream disposition requires its own valid explanation, including for recovery. The SDK checks observed output and diagnostics independently.
