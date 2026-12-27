# Host admission and RTSP exchanges

Only a trusted host adapter may open or operate `admission`. Keep the peer, grant decisions and verified evidence under host control. Give a component its scoped [reporting](reporting.md) callback. Never forward a guest-supplied command, identity, evidence or grant into this endpoint. In-process libraries run with the embedding application's privileges.

Each handle owns one SDK request or session. Open with `{}` for an admission request. Optional JSON fields are `session` (true for an active session), `component` (default `host`), `plugin`, `capacity` (1–65535 recent audit events, default 128), `deadline_ms` (unsigned 32-bit duration measured from open on the host monotonic clock) and `publish_audit` (default false). Use only log-safe text without secrets. Component and plugin names, error lines, candidate names and failure explanations must meet the SDK's one-line purpose limits.

## Decisions

* `target` returns the target kind and serial. `policy` returns the SDK's policy version. Methods without input accept empty bytes.
* `report` accepts a registered reason and optional error, for example `{"reason":"HDR_UNAVAILABLE"}`. The report is observational and returns JSON null.
* `assess` accepts a condition of that same shape plus host evidence. The following example describes one failed backend while alternatives remain under review.

```json
{"condition":{"reason":"ENCODER_NO_VIABLE_BACKEND"},"evidence":{"fallbacks":{"complete":false,"candidates":[{"name":"hardware","status":{"failed":"No compatible device"}}]}}}
```

Evidence may also be `"observation"`, `"verified_security_violation"` or `"deadline"`. Use the security case only for a violation verified against the same target. Deadline evidence requires a configured deadline. Fallback statuses are `"available"`, `"untested"`, `{"failed":"why"}` or `{"incompatible":"why"}`. Mark the inventory complete only after accounting for every eligible provider. The SDK returns `audit_id` and `decision`. Decisions are `"continue"`, `"needs_evidence"`, `{"use_fallback":"name"}`, `"reject"`, `"terminate"` or `"already_enforced"`. The host owns further preparation and stream policy.

* Session-only `withdraw` assesses operator withdrawal after the host verifies the affected connection. `settle` closes the session's enforcement gate and returns its original action or null.
* `audit` snapshots the bounded journal in insertion order. Each event includes the effective classification, decision, target, source, policy, reason, evidence and audit ID. With `publish_audit`, the peer receives each event via `admission.audit` before enforcement. A failed write increments `delivery_failures` and triggers the SDK emergency stderr logger.
* On authorized enforcement, `admission.enforce` receives `{"target":{"serial":1,"kind":"request"},"reason":"AUTH_INVALID","audit_id":2}` or its session equivalent, once per target. The trusted host must act on that receipt. Return empty bytes on callback success. `enforcement` returns null or `{"action":...,"delivered":true}`. A missing or failed callback leaves delivery false and preserves the receipt for the host.

## Driver checks

`driver.core` returns host dependencies. Pass a JSON string ID to `driver.name`, `driver.linux_module` or `driver.inspect` to obtain a catalog name, permitted Linux module name or finding (state, detail, optional version). `driver.available` takes the SDK driver declaration array and returns the host's plugin eligibility result, logging any SDK warnings. Driver checks neither install software nor decide stream admission.

## Governed RTSP listener

Each request receives a fresh SDK exchange target. It shares the endpoint journal but has its own writer and enforcement gate. Configure the plugin identity and supply a trusted peer. Close and reopen the endpoint to reset an absolute preparation deadline.

1. Call `exchange.listen`. The callback `admission.grants` receives the plugin ID as a JSON string. Return the verified exact bind address, allowed peer IPs and purpose, for example `{"bind":"127.0.0.1:0","peers":["127.0.0.1"],"purpose":"Preview"}`. The reply includes `status` and the actual `local` address.
2. Call `exchange.serve` to poll one exchange. The SDK checks the peer before `admission.begin` receives its address. Reset the host's authenticated codec and return empty bytes. `admission.open` consumes raw chunks of at most 4096 bytes (65536 bytes total). Return empty until the envelope is complete, then return exactly one authenticated RTSP message. The SDK validates framing. `admission.seal` receives the host-framed response and must return its nonempty protected envelope. Keep codec keys and state in trusted host code.
3. `admission.prepare` initially receives `peer`, `method`, `target`, `cseq`, `headers` (pairs), `body` (bytes) and `admission` (target identity). Return one JSON step at a time. Each subsequent invocation receives `{"result":...,"pending":true}` with actual operation result and pending flag. At most 256 steps run in one exchange.
4. `exchange.close` releases the listener and returns whether one existed. Closing the endpoint also drops it.

| Step | Meaning |
| --- | --- |
| `{"op":"begin","stage":"encoder"}` | Start or replace an attempt. False means no retry is available |
| `{"op":"advance","stage":"capture"}` | Advance preparation on the current attempt |
| `{"op":"single_use","stage":"application"}` | Mark an operation before starting irreversible side effects. Retries remain disabled |
| `{"op":"retire"}` | Retire attempt authority |
| `{"op":"assess","request":...}` | Apply the same trusted assessment format to the current exchange or attempt |
| `{"op":"reply","headers":[["Public","OPTIONS"]],"body":[],"after_write":true}` | Complete preparation with an SDK-validated response. Optional `admission.written` runs after successful delivery |
| `{"op":"refuse","reason":"launch_ended"}` | Present a verified refusal to the host authority. `admission.authorized` receives the action on the SDK retirement thread once authorized |

Stages are application, capture, encoder, input, audio, display, resource and transport. Refusal reasons are unauthorized, invalid, encryption_required, incompatible_profile, launch_ended, application_unavailable, application_resource_fenced and deadline. The SDK retains final control over response status, framing and refusal. A deadline must actually have elapsed. A callback failure during preparation prevents successful packet delivery.

Successful polling returns `idle` or `served` (including clean EOF) and a callback failure flag. Denials return `denied`, reason and audit ID. I/O failures return `io`, kind and audit ID. Authorization and response receipt do not prove a reservation cleanup finished. Supervise the retirement worker and track actual cleanup separately.
