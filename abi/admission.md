# Host admission and RTSP exchanges

Only a trusted host adapter may open or operate `admission`. Keep the peer, grant decisions and verified evidence under host control. Give a component its scoped [reporting](reporting.md) callback. Never forward a guest-supplied command, identity, evidence or grant into this endpoint. In-process libraries run with the embedding application's privileges.

Each handle owns one SDK request or session. Open with `{}` for an admission request. Optional JSON fields are `session` (true for an active session), `component` (default `host`), `plugin`, `capacity` (1–65535 recent audit events, default 128), `deadline_ms` (unsigned 32-bit duration measured from open on the host monotonic clock), `publish_audit`, `emergency_callback` and `diagnostic_callback` (all default false). Use only log-safe text without secrets. Component and plugin names, error lines, candidate names and failure explanations must meet the SDK's one-line purpose limits.

## Decisions

* `target` returns the target kind and serial. `policy` returns the SDK's policy version. Methods without input accept empty bytes.
* `report` accepts a registered reason and optional error, for example `{"reason":"HDR_UNAVAILABLE"}`. The report is observational and returns JSON null.
* `assess` accepts a condition of that same shape plus host evidence. The following example describes one failed backend while alternatives remain under review.

```json
{"condition":{"reason":"ENCODER_NO_VIABLE_BACKEND"},"evidence":{"fallbacks":{"complete":false,"candidates":[{"name":"hardware","status":{"failed":"No compatible device"}}]}}}
```

Evidence may also be `"observation"`, `"verified_security_violation"` or `"deadline"`. Use the security case only for a violation verified against the same target. Deadline evidence requires a configured deadline. For ordinary targets, the host attaches the reason and SDK audit ID of the last unresolved host assessment on that same target, even after journal eviction. A matching fallback selection clears it. A component report cannot set this evidence. Fallback statuses are `"available"`, `"untested"`, `{"failed":"why"}` or `{"incompatible":"why"}`. Mark the inventory complete only after accounting for every eligible provider. The SDK returns `audit_id` and `decision`. Decisions are `"continue"`, `"needs_evidence"`, `{"use_fallback":"name"}`, `"reject"`, `"terminate"` or `"already_enforced"`. The host owns further preparation and stream policy.

* Session-only `withdraw` assesses operator withdrawal after the host verifies the affected connection. `settle` closes the session's enforcement gate and returns its original action or null.
* `audit` snapshots the bounded journal in insertion order. Each event includes the effective classification, decision, target, source, policy, reason, evidence and audit ID. With `publish_audit`, the peer receives each event via `admission.audit` before enforcement. A failed write increments `delivery_failures` and triggers the SDK emergency logger. With `emergency_callback`, the peer receives `admission.emergency` with the original `event` and a log-safe `error` before enforcement. Failed or unconfigured emergency callbacks fall back to the SDK stderr logger. Return empty bytes to acknowledge either audit callback.
* On authorized enforcement, `admission.enforce` receives `{"target":{"serial":1,"kind":"request"},"reason":"AUTH_INVALID","audit_id":2}` or its session equivalent, once per target. The trusted host must act on that receipt. Return empty bytes on callback success. `enforcement` returns null or `{"action":...,"delivered":true}`. A missing or failed callback leaves delivery false and preserves the receipt for the host.

Set `diagnostic_callback` to receive SDK driver and RTSP diagnostics via `admission.diagnostic` as structured [log events](diagnostics.md). The RTSP logger uses a bounded worker queue. Keep the callback available until release, including after endpoint close. Unconfigured or failed deliveries use the SDK stderr sink.

## Driver checks

`driver.core` returns host dependencies. Pass a JSON string ID to `driver.name`, `driver.linux_module` or `driver.inspect` to obtain a catalog name, permitted Linux module name or finding (state, detail, optional version). `driver.available` takes the SDK driver declaration array and returns the host's plugin eligibility result, logging any SDK warnings. Driver checks neither install software nor decide stream admission.

## Shared network authority

Call `network.open` with a configured plugin and trusted peer to attach a [network](network.md) broker to this authority. The host-supplied `network.grants` plugin ID must match the configured identity. Use `network.call` with the network method name, a single LF byte and the operation's original payload. The reply is the original network operation result. Retrieve denials and other network events via the top-level `audit` operation. Each network request gets a separate target in that journal. Network evidence includes the approved purpose, SDK finding and a structured `endpoint` with the operation and its peer, bind or local address fields. `network.close` drops all associated handles together and returns whether a broker was attached.

## Governed RTSP listener

Each request receives a fresh SDK exchange target. It shares the endpoint journal but has its own writer and enforcement gate. Configure the plugin identity and supply a trusted peer. Close and reopen the endpoint to reset an absolute preparation deadline.

1. Call `exchange.listen`. The callback `admission.grants` receives the plugin ID as a JSON string. Return the verified exact bind address, allowed peer IPs and purpose, for example `{"bind":"127.0.0.1:0","peers":["127.0.0.1"],"purpose":"Preview"}`. The reply includes `status` and the actual `local` address. An explicit `lan:true` in the approved grant opts into the [network](network.md) private-subnet policy using the trusted `network.netmask` callback.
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

Built-in stages are application, capture, encoder, input, audio, display, resource and transport. Declare additional stage names at trusted endpoint open, for example `{"stages":["decoder negotiation","capture retry"]}`. Supply fixed host labels only. Never derive them from client, plugin or request data. Names must be nonblank, trimmed, log-safe single lines up to 128 UTF-8 bytes. A configuration accepts up to 256 entries. The host SDK retains static labels, so the loaded library reserves up to 256 distinct custom names for its lifetime. Existing names reuse storage. Invalid or over-limit registrations return an error without creating an endpoint. Preparation callbacks can select only built-in or locally declared names. Repeating a stage compares the exact name for unresolved retry evidence.

 Refusal reasons are unauthorized, invalid, encryption_required, incompatible_profile, launch_ended, application_unavailable, application_resource_fenced and deadline. The SDK retains final control over response status, framing and refusal. A deadline must actually have elapsed. A callback failure during preparation prevents successful packet delivery.

Successful polling returns `idle` or `served` (including clean EOF) and a callback failure flag. Denials return `denied`, reason and audit ID. I/O failures return `io`, kind and audit ID. Authorization and response receipt do not prove a reservation cleanup finished. Supervise the retirement worker and track actual cleanup separately.

## Trusted cross-thread ownership

Use `streaming_share_v1` on the idle owner, then `streaming_open_shared_v1` on the consuming thread. The shared handles keep their service and callback registrations alive after the original endpoint closes. Retire every endpoint and release each shared handle. These capabilities are for trusted host code only.

* `session` requires a session owner. Open another `admission` endpoint with that shared handle, `{}` and no callback. The endpoint can read `target`, `policy`, `audit`, `enforcement` and `delivery_failures`, assess `withdraw` and call `settle`. It uses the original identity, journal, one-shot enforcement callback and SDK settlement gate. It cannot install callbacks, override the origin or export another authority. An audit callback must never wait for an assessment or settlement on the same target. Direct reentry from the recording thread returns BUSY.
* `network` is available only on a trusted component origin without a plugin ID. It exports the host authority and shared journal. The receiving network host must independently verify the plugin identity and grants on registration. This capability does not transfer existing connections. Use `network.open` on the original endpoint instead to require the same bound plugin ID.


## Encoder handoff

The [registry](registry.md) accepts a `request` or `exchange` capability, optionally paired with an `active_session` capability from the same admission host. Open it with `"admission":"shared"` and the selected capabilities. Keep the registry under host control. It receives the SDK target, journal and enforcement gate. Target serials are for correlation only.

* For ordinary admission, export `request` from the request owner. To create a matching session, export `admission_host` from that owner and open another `admission` with this capability, `{"session":true}` and no new callback. This creates a distinct session under the original host, origin, deadline and journal. Export `active_session` from this session owner.
* The registry takes the request once at startup and the active session once at activation. Repeated exports contend for the same target. The original owner keeps observation, status, journal access and session withdrawal and settlement after transfer. Further `assess` calls must go through the consuming registry. Settled or enforced targets cannot transfer.
* For RTSP, export `exchange` on the idle trusted listener endpoint with a configured plugin and peer. A session owner can also supply its own `active_session`. Reserve at most one exchange at a time. An idle poll retains the reservation. Closing the listener, handling a connection or failing the poll consumes it. In `admission.prepare`, return a `begin` step. Invoke registry startup on the separate registry endpoint during preparation after the first successful begin. This grant expires on replacement, retirement or callback loop exit. Late provider results are subject to the SDK's retired-attempt rules. Use the writer's `refuse` step for an elapsed exchange deadline.
* The registry may activate the paired session only after a successful reply for that exact attempt reaches the writer's after-write callback. Use `after_write:true` to activate in `admission.written`, or activate after the successful serve call. A later retry's reply cannot authorize an earlier attempt.
