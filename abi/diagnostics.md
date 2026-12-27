# Diagnostics, lifecycle and privilege inspection

Open `diagnostics` on a trusted host or provider's owning thread. The default
configuration is `{}`. Optional fields are `owner` (a host-selected diagnostic
label, default `native`), `worker_logger` (use the SDK's asynchronous bounded
sink), and `recorder_capacity` (trusted host process opt-in, see below).
Labels use 1–128 ASCII letters, digits, dots, underscores or hyphens. Use
log-safe labels without addresses, credentials or payloads.

Inputs and successful results use UTF-8 JSON, except where marked binary.
Use an empty span for no argument. Void methods return JSON `null`. A peer
responds synchronously once per invocation, including for ignored results.
The native interface reports invalid data as INVALID, a failed service as
FAILED and unknown methods as UNSUPPORTED. Callback status propagates on
`trace.action`. Warning and failure records describe local effects. The
host retains stream decisions and independently checks operations.

## Diagnostics and decisions

`log` validates one SDK diagnostic and invokes `diagnostics.record` with
its canonical JSON. The following are example inputs, one per call.

```json
{"level":"Info","message":"Capture started"}
```

```json
{"operation":"capture","action":"FailOperation","reason":"No camera","audit_id":7}
```

```json
{"warning":"Camera unavailable","operation":"capture","action":"UseFallback","reason":"Device busy","outcome":"Using alternate camera","audit_id":7}
```

Levels are Trace, Debug, Info, Warn, Error and Fatal. Actions are
FailOperation, UseFallback and Degrade. An audit ID is optional. Use the ID
from the original host decision. The peer binds the verified identity and
timestamp. Direct delivery failures surface from `log`. In worker mode a
successful write means the SDK accepted the event for forwarding.

| Method | Input | Result |
| --- | --- | --- |
| `outcome.fulfilled` | none | `{"disposition":"Fulfilled"}` |
| `outcome.explain` | warning as above | Changed decision with the complete explanation, even if logging fails |
| `outcome.carry` | previously logged warning | Same decision without resubmitting it |
| `outcome.forward` | `{"wrapper":{},"downstream":{"disposition":"Fulfilled"},"same_result":true}` | `{"inherited":true,"decision":{"disposition":"Fulfilled"}}` |
| `outcome.check` | `{"decision":{"disposition":"Fulfilled"},"expected":"Fulfilled","success":true}` | Verified decision or an error plus a best-effort violation diagnostic |

`{}` represents a pending decision. Always check a forwarded decision before
accepting it. Set the optional `expected` disposition and `success` using
independently observed effects. A changed disposition is encoded as
`{"Changed":"UseFallback"}`, for example.

## Provider lifecycle

One handle owns one provider attempt. A new handle starts in `"preparing"`.
The following methods operate on the actual SDK provider scope.

| Method | Input | Effect |
| --- | --- | --- |
| `lifecycle.state` | none | Return preparing, running, retiring or finished |
| `lifecycle.started` | none | Mark ready and return state. Prior cancellation wins |
| `lifecycle.reserve` | `"independent"`, `{"shared":"camera.0"}` or `{"after_release":"camera.0"}` | Reserve a host-selected resource key before acquisition |
| `lifecycle.defer` | JSON label string | Register a cleanup step |
| `lifecycle.helper` | `{"name":"audio","capacity":4}` | Start a FIFO helper. Each handle allows up to 16 distinct helpers and capacities 1–1024 |
| `lifecycle.send.audio` | binary job | Enqueue an owned copy for the named helper. Full or stopped queues fail immediately |
| `lifecycle.cancel` | none | Stop helper intake and return state |
| `lifecycle.cancelled` | none | Read cancellation as a boolean |
| `lifecycle.finish` | none | Cancel, join helpers, run deferred cleanup in reverse order, release confirmed claims and return state |

Closing also finishes the scope. Helpers call `diagnostics.work.audio`
(substitute the registered name) on a worker thread. The payload is the
submitted bytes. Errors trigger a warning, successful reply bytes are ignored.
The cleanup callback `diagnostics.cleanup` receives the JSON label and must
return JSON `null` on success or e.g. `{"reason":"Flush failed","audit_id":7}`.
A failed release triggers the SDK warning path and prevents unsafe resource
reuse. Use bounded callback work. Finish joins running helpers, and a blocked
callback can hold teardown. Asynchronous delivery can outlive the handle.
Keep callback code and runtime loaded until the peer's final release.

## Timing

`trace.enabled` returns whether a recorder was bound when the handle opened.
`trace.action` accepts e.g. `{"operation":"capture.poll","budget_ns":5000000}`.
The SDK enters the action on the current thread, records callback entry and
exit stages, calls `diagnostics.action` with the original input and returns
the binary response unchanged. The budget annotates the trace. The host
enforces timeouts. `trace.stage` takes a JSON label string of up to 64
characters and emits a worker milestone.

Only a trusted host should set `recorder_capacity` (1–65536). This installs
the SDK's single process-wide recorder or resumes the ABI's existing recorder
at the original capacity. Installation is permanent for that SDK instance.
Open the reader before opening traced providers. An active reader or a
recorder already owned outside this ABI prevents acquisition. Closing the
reader leaves the bounded feed running. A later reader can receive queued
events from the entire host, including other providers' log data.

`trace.read` returns `{"events":[],"dropped":0}` with up to 256 events and
the cumulative SDK loss count. Each event has `kind` and `at_ns` relative to
installation. Correlate queued, started, stage and finished events by `id`.
The queued `terminal_lost` flag reflects the time of reading. Later losses
increase the cumulative counter. Worker stages carry the instance ID and
warnings carry an optional action ID.

## Privilege metadata

These methods inspect declarations and startup snapshots only. A caller
can construct arbitrary metadata. Always ask the host broker to authorize
each actual operation and honor revocation.

| Method prefix `privileges.` | Input | Result |
| --- | --- | --- |
| `validate` | request with optional `level` (user, admin, root), `required` and `optional` operation arrays | Validated declaration |
| `with_private_storage` | request, e.g. `{}` | Validated worker request with state and settings required |
| `private_storage` | none | The two private operations |
| `network` | `["tcp","camera"]` or `["udp","camera"]` | Named worker operation |
| `file` | `["read","clip"]` or `["write","clip"]` | Named worker operation |
| `snapshot` | `{"level":"user","revision":1,"operations":[]}` | Validated and sorted effective grants |
| `native` | root snapshot with additional `owner` and `artifact` fields | Validated native metadata |
| `allows`, `native_allows` | JSON pair of the corresponding snapshot and one operation | Boolean exact match |
| `worker_startup`, `native_startup` | none | Process launch metadata or null |

An operation is e.g. `{"interface":"vibeshine.worker","major":1,"operation":"state"}`.
For native metadata use `publisher:<fingerprint>:<module-id>` for the owner.
The fingerprint and artifact digest each require 64 lowercase hex digits.
