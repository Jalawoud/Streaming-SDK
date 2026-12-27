# Host encoder registry

Open one `registry` endpoint per admission in trusted host code. The host owns registration, selection, request binding and the transition to an active session. Give plugins only their scoped callbacks. The endpoint does not control external streams directly. Its host must read the decision receipts, match the target to its request or session and apply the resulting action.

```json
{"providers":["local"],"configured":["approved"],"ffmpeg":true,"order":["approved/fast","ffmpeg/software"],"ceiling_bps":12000000}
```

Every property is optional. The default registry has no providers. The built-in FFmpeg provider requires the `vibeshine-encode` feature. Only supply verified configured package IDs in `configured` so the host SDK can share their discovery budgets. The trusted ceiling applies to live controls and FFmpeg startup. Unlisted backends remain ahead of ordered entries. Set `pending_alternative` to true if the host is still considering a different input representation during admission.

Use a thread-safe peer for all registered callback providers. The provider named `local` receives `registry.local.encoder.enumerate`, `registry.local.encoder.probe` and the other [encoder callbacks](encoder.md) with the same request and reply bytes. The SDK runs these on worker threads and serializes exclusive resource reuse by provider ID across registry instances. Close initiates bounded retirement. Keep callback state available until the final release.

## Selection and lifetime

Call `qualifies_offer` or `start` with a JSON object containing `config` from the encoder domain and optional `selection`. Supported selections are `"Auto"`, `{"Require":"ffmpeg/software"}`, `{"Prefer":"fast"}` and `{"PreferExcluding":{"preferred":"fast","excluded":["local/slow"]}}`. Only when the host cannot verify the configured adapter, set `adapter_inventory_incomplete` to a boolean indicating whether the inventory is incomplete.

- `qualifies_offer` checks the profile before admission and returns a boolean. It never creates an enforcement target.
- `start` performs discovery, qualification, fallback and startup, binds the request and returns its numeric ID. An unresolved retry keeps the same request. Inspect `audit` and `enforcement` on failure.
- `activate` transitions once to the host-managed session and returns its new numeric ID. Call only after admission. `selected` returns a qualified backend name. `ensure_available` retries recovery and returns the SDK recovery route.
- `audit` returns the latest 256 decision summaries in order. `enforcement` returns null or a receipt with target, phase, reason and audit ID. Once enforced, further work on the handle is refused. An individual failed encoder operation alone cannot authorize a refusal.
- `control` accepts an encoder control and returns a completion with the reported decision and either an Ok status or an Err string. Endpoint-level errors indicate dispatch or validation failures.
- `encode` takes one [encoder input packet](encoder.md). It and `poll` return zero or more encoded packets. Each packet starts with the unsigned 64-bit little-endian length of the following encoder Output packet, including the metadata line and newline. Empty bytes indicate no ready output.
- `drain` returns one encoder drain packet without a length prefix. Continue until Complete.

For asynchronous work use `request_encode`, `request_output`, `request_drain`, `request_control` or `request_bitrate` (JSON bits per second). One request can be outstanding. A busy submission was never accepted. An accepted request returns null. Poll `finish` until it returns the operation reply or a terminal error. BUSY from `finish` retains the receipt. Bitrate completion reports the effective applied rate or null alongside the provider decision. Only `audit` and `enforcement` are available while waiting.

The registry uses the default host conversion policy. Device-specific color matrix predicates, arbitrary external target injection and custom encoder hook factories remain in the Rust host service.
