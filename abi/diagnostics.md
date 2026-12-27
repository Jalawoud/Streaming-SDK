# Diagnostics, lifecycle and privilege inspection

Open `diagnostics` on a trusted host or provider's owning thread. The default
configuration is `{}`. Optional fields are `owner` (a host-selected diagnostic
label, default `native`), `sink` (see below), `worker_logger` (use the SDK's asynchronous bounded
sink), and `recorder_capacity` (trusted host process opt-in, see below).
Labels use 1–128 ASCII letters, digits, dots, underscores or hyphens. Use
log-safe labels without addresses, credentials or payloads.

Inputs and successful results use UTF-8 JSON, except where marked binary.
Use an empty span for no argument. Void methods return JSON `null`. A peer
responds synchronously once per invocation, including for ignored results.
The native interface reports invalid data as INVALID, a failed service as
FAILED and unknown methods as UNSUPPORTED. Callback status propagates on
`trace.action`, `activity.enter` and `activity.context`. Warning and failure records describe local effects. The
host retains stream decisions and independently checks operations.

## Diagnostics and decisions

`log.owner` returns the identity bound at open, including when the asynchronous
logger is enabled. Only the trusted host selects this label. `log` validates
one SDK diagnostic. The default `peer` sink sends canonical
JSON to `diagnostics.record`. The `failures` sink uses the same callback
with the SDK's legacy failure schema. It flattens warnings and skips
ordinary messages. Use `stderr` for host-formatted standard error or
`worker` for a worker's negotiated diagnostic stream.

`log.message` accepts `[level,message]`. `log.warning` accepts
`[warning,reason,outcome]` and uses the default feature operation.
`log.forward` takes a binary batch of complete newline-delimited
worker records. The SDK skips malformed and incomplete lines and
continues delivery even if the underlying sink fails.

`log.forward_with_stages` accepts the same batches and also passes validated
worker milestones to this instance's trace. For example, a complete line
can carry `{"trace_stage":"encoder.ready","omitted":3}` followed by LF.
The SDK decoder limits each line to 2048 bytes including LF and each
reported omission count to 4096. It reports the first 32 valid stages per
second within a batch, then counts additional stages as lost. Supply complete
lines and use this decoder for worker bytes. For already attributed records,
the [logs service](logs.md) can export `forwarded_logger` to avoid recording
the same trace warning twice.

The following are example inputs for `log`, one per call.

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
| `outcome.fulfill` | any JSON value | SDK completion with result and fulfilled decision |
| `outcome.report_violation` | `[operation,cause,effect]` | Validate and submit a best-effort violation warning |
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
| `lifecycle.claim` | `[name,reuse]` using the same policy as reserve | Hold an independently releasable claim by name |
| `lifecycle.confirm_release` | claim name | Confirm release once the resource has actually been relinquished |
| `lifecycle.pin_owner` | resource name | Pin the registered opaque `provider.owner` resource until released or finished |
| `lifecycle.drop_owner` | pinned name | Drop the scope pin under SDK destructor containment while claims remain held |
| `lifecycle.log` | SDK diagnostic | Use the active provider context's logger |
| `lifecycle.warn` | `{"reason":"Flush failed","audit_id":7}` | Report cleanup failure and return the normalized reason and optional audit ID |
| `lifecycle.warn_within` | `[reason,budget_ns]` | Start best-effort warning delivery and bound the caller's wait |
| `lifecycle.finish_with` | label string | Run an explicit cleanup callback after helper retirement and before deferred releases |
| `lifecycle.defer` | JSON label string | Register a cleanup step |
| `lifecycle.helper` | `{"name":"audio","capacity":4}` | Start a FIFO helper. Each handle allows up to 16 distinct helpers and capacities 1–1024 |
| `lifecycle.send.audio` | binary job | Enqueue an owned copy for the named helper. Full or stopped queues fail immediately |
| `lifecycle.cancel` | none | Stop helper intake and return state |
| `lifecycle.cancelled` | none | Read cancellation as a boolean |
| `lifecycle.finish` | none | Cancel, join helpers, run deferred cleanup in reverse order, release confirmed claims and return state |

A separate claim survives `lifecycle.finish` until confirmation. Closing
without confirmation leaves that resource fenced for this SDK instance.
When transferring an owner to the scope, unregister the original C resource
slot after successfully pinning it. Other pins and external references
keep that owner alive. The ABI never dereferences a provider owner pointer.

Closing also finishes the scope. Helpers call `diagnostics.work.audio`
(substitute the registered name) on a worker thread. The payload is the
submitted bytes. The scoped service `lifecycle.cancelled` takes empty input
and reports cancellation to the running helper. Errors trigger a warning,
and successful reply bytes are ignored.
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
characters and emits a worker milestone. A trusted host can instead use
`trace.worker_stage` with `{"name":"capture.ready","omitted":3}` or
`{"name":null,"omitted":3}` to account for lost stages without a milestone.
The count is an unsigned 32-bit number. `trace.warning` records a validated
warning, failure or Warn, Error or Fatal log directly in the trace under
this logger's owner, without submitting it to the sink. A normal `log`
already performs this attribution. The `trace.mark` endpoint also
reports a stage within an existing thread-local SDK activity or through a
configured worker trace channel when no activity is active.

### Activities across callbacks and threads

Use `trace.queue` to start tracking work that outlives one callback.
`{"operation":"video.presentation","track":"video","budget_ns":8000000}`
returns a nonzero integer handle. `trace.queue_at` requires one additional
field, `age_ns`, the elapsed nanoseconds from the observed event to this call.
The SDK subtracts that duration from a monotonic time sample. Timestamps
before the recorder epoch appear as zero in `trace.read`. The `input` and
`video` tracks each start a new flow. A `plugin` activity inherits its
parent's flow if present. The SDK derives parent, instance and flow IDs.
Activity handles are local to their pool and separate from recorder event IDs.

| Method | Example input | Effect |
| --- | --- | --- |
| `activity.enter` | `1` | Emit Started and invoke `diagnostics.enter` in the activity |
| `activity.context` | `1` | Invoke `diagnostics.context` in the same activity without emitting Started |
| `activity.mark` | `[1,"encoder.submitted"]` | Record a stage without starting or consuming the activity |
| `activity.finish` | `[1,"timed_out"]` | Finish with the selected outcome |
| `activity.result` | `[1,true]` | Finish as completed on success or failed otherwise |
| `activity.drop` | `1` | Release an unfinished activity as interrupted |

The callback receives the handle as JSON and replies with arbitrary bytes.
The SDK restores the previous thread context on return. Success leaves the
activity available for later work. Callback failure reports failed, consumes
the handle and propagates the callback error. Invalid arguments leave the
handle available. A terminal method consumes the handle exactly once.
Valid outcomes are `completed`, `failed`, `idle`, `interrupted`, `timed_out`,
`discarded`, `replaced` and `busy`.

During `diagnostics.enter`, `diagnostics.context` and `diagnostics.action`,
call [scoped reverse services](include/streaming_resources.h) synchronously
on the callback thread. They expire on return.

- `trace.mark` accepts a stage label of up to 64 characters. `trace.warning`
  accepts the same diagnostic as the endpoint and correlates it to the action.
- `trace.observe_outcome` records an outcome string for the current scope.
  `trace.outcome` with empty input returns that observation, initially
  `"completed"`. The explicit terminal method or callback status determines
  the final record.
- `trace.queue` and `trace.queue_at` create children in the same pool.
  Keep the returned handles to finish them after the callback.

The pool holds up to 256 live activities, including active callbacks.
Additional queues fail until a slot is free. Handles are never reused.
The trace and activity requests above are limited to 8192 bytes each.
When tracing is disabled, queues still return handles and callbacks run.
Check `trace.enabled` first to skip optional tracking.

For a thread handoff, [share](include/streaming_shared.h) `activities`
from the idle source and open a second `diagnostics` endpoint with that
service on the receiving thread. Give it its own peer and omit `owner` and
`recorder_capacity`. The new endpoint inherits the same trace instance
and owner. A conflicting owner is rejected. The service conveys access to
every activity in this pool, so restrict it to trusted participants. It
does not share the recorder reader, callback registrations or provider scope.
Concurrent use of an activity during a callback returns BUSY. Other handles
remain available. Closing an endpoint releases its pool reference.
Releasing the last endpoint or service interrupts all unfinished activities.

### Reading events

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
| `is_private_storage` | operation | Whether this is a standard private operation |
| `method` | `[level,operation]` | Validated method operation at the specified level |
| `hook`, `read`, `publish` | hook or topic name | Validated SDK hook, event read or event publish operation |
| `parse_network`, `parse_file` | operation string, e.g. `"network.tcp.camera"` | Recognized transport or file action paired with its alias, or null |
| `network` | `["tcp","camera"]` or `["udp","camera"]` | Named worker operation |
| `file` | `["read","clip"]` or `["write","clip"]` | Named worker operation |
| `snapshot` | `{"level":"user","revision":1,"operations":[]}` | Validated and sorted effective grants |
| `native` | root snapshot with additional `owner` and `artifact` fields | Validated native metadata |
| `allows`, `native_allows` | JSON pair of the corresponding snapshot and one operation | Boolean exact match |
| `worker_startup`, `native_startup` | none | Process launch metadata or null |

An operation is e.g. `{"interface":"vibeshine.worker","major":1,"operation":"state"}`.
For native metadata use `publisher:<fingerprint>:<module-id>` for the owner.
The fingerprint and artifact digest each require 64 lowercase hex digits.
