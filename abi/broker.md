# Session service broker

The `broker` domain requires `host-managers` on Linux or Windows. Keep the handle,
configuration, methods, storage paths, graph file, identity, display callback
and published diagnostics inside the trusted host. The host binds the
authenticated session and reviews each grant before opening. Never relay
worker commands to this endpoint. Use the [worker interface](interfaces.md)
for callers in another process. Native code in the same process already has
the host's OS privileges.

## Opening a session

This host configuration registers one built-in provider, then lets a
host-owned stream call a single operation.

```json
{
  "caller":"stream",
  "grants":[{"interface":"example.video","major":1,"operation":"bitrate"}],
  "builtins":[{
    "owner":"owner.video",
    "descriptor":{"id":"example.video","major":1,"minor":0,"operations":["bitrate"]}
  }]
}
```

Send `service.call` with
`{"interface":{"id":"example.video","major":1,"min_minor":0},"operation":"bitrate","input":21}`.
The broker runs the built-in on its supervised thread. Its callback
`provider.call` gets
`{"caller":"builtin:stream","owner":"owner.video","interface":"example.video","major":1,"operation":"bitrate","input":21}`.
Return `{"decision":{"disposition":"Fulfilled"},"result":{"Ok":42}}`.
The caller receives `{"Ok":42}`. A dropped decision invalidates a reply.
Callbacks must be thread safe, bounded and independent of the waiting
caller. Each built-in defaults to no outbound grants. Supply a `grants`
array alongside its descriptor to authorize specific outbound operations.
Inside `provider.call`, use `streaming_service_v1` on the callback thread
with a [service method](interfaces.md) such as `call` and its JSON input.
The active SDK call supplies the provider identity and caller chain. This
scope expires at callback return. Avoid reentering the waiting broker handle.

Set `"init":true` beside a built-in's descriptor for an initialization
callback on the supervised thread, whether registered directly or selected
by an operator graph. The callback `OWNER.worker.run` receives the interface
descriptor and must return JSON null. A failed initialization retires that
provider and runs registered cleanup. Omitting `init` preserves the original
callback sequence.

During initialization and `provider.call`, use `streaming_service_v1` with
the [worker services](state.md) for cancellation, logging, resource
reservations, deferred cleanup and bounded helpers. A helper created in a
callback accepts jobs during that callback. The host receives raw jobs on
`OWNER.worker.work.NAME` and cleanup labels on `OWNER.worker.cleanup`.
Return JSON null after successful cleanup. Helpers can check cancellation
but cannot use the provider's outbound service grants. The `provider.call`
event itself keeps its original name and includes the owner in its payload.

All fields are optional. Omitting grants gives the caller no permissions.
The caller defaults to `moonlight`. A trusted `play` object for that caller
takes the [StreamInfo](../host/src/session.rs) field `stream` plus optional
authenticated `client` and `seat` strings. Create a new instance on every
PLAY. `timeout_ms` bounds a service or observation request to 1–5000 ms,
defaulting to 5000. The host retains responsibility for handling a late
or failed request. The API never terminates a stream on a callback's behalf.

Set `database` to the private host settings database and `graph` to an
absolute [operator configuration](../host-plugins/owner-interfaces.md)
path to load the SDK-managed provider and layer graph. The file can select
a matching built-in by name. Loading seals this configuration. Graphs use
the SDK's default native approval policy. For a graph declared by calls,
omit `graph`. A Linux root host must select an explicit non-root
`worker_account` with numeric `uid` and `gid` in the file or at open.

## Configuring a graph

Configure on the opening thread. On registration failure discard the
partial graph. Call `activate` to publish the complete graph. Service calls
and consumers automatically seal it. Later changes require a new instance.

| Method | JSON input |
| --- | --- |
| builtin | One entry from the opening configuration's builtins array |
| provider | Object with signed, interface, major and optional media and access |
| layer | Same, with a required operations array |
| layer.retryable | As for layer, without access. A launch failure leaves the operations reserved and allows a retry |
| unavailable | [interface, major, operations] to reserve a mandatory layer |
| hook | Object with name, timeout_ms and participants (interface, major, operation, optional min_minor) |
| topic | Object with name and capacity from 1 through 64 |
| monitor | No input. Enable session snapshot queries |
| display | [provider, resource] for the single operator-assigned display |
| delegate | Object with origin, entry, provider, effect as defined in the SDK [authority rules](../host-plugins/src/interfaces/authority.rs) |
| delegate_deferred | Object with rule and ttl_ms for a separately approved deferred effect |

The `signed` field is an object with absolute `directory`, `package`
(id, pinned_key, executable, signature and optional drivers and updates)
and optional `scope`. Verification precedes activation. The SDK checks
the publisher, driver declarations, revision and deployment policy.
The [WorkerMedia and WorkerAccess](../host-plugins/src/interfaces.rs)
fields default to no grants. They may expose network peers, an encoder,
GPU device access, outbound service methods and private state. Select
only resources authorized for this exact verified worker.

The optional display adapter receives `display.prepare` with the assigned
pair. Use the same immutable resource key on every route to that output.
The SDK reserves the key before mutation. Save restoration state before
changing anything. Reply with a checked completion such as
`{"decision":{"disposition":"Fulfilled"},"result":{"Ok":null}}`.
Cleanup invokes `display.restore` even after an attempted preparation with
an invalid reply. Return JSON null only once restoration is confirmed.
Failed cleanup keeps the resource fenced. Windows hosts may call
`display.targets` to list native targets.

## Operations

- Prefix [brokered caller methods](interfaces.md) with `service.` to use
  the fixed caller and its grants. Examples include `service.call_reported`,
  `service.resolve`, `service.hook.chain`, `service.topic.publish` and
  `service.topic.latest`. Use `service.invoke_raw` or
  `service.invoke_reported_raw` for an already serialized input string.
  Service-level failures remain in the JSON result.
  Inspect those results even after successful ABI completion.
  Outside PLAY, `service.default` takes [method, input] without the prefix
  and uses the SDK default deadline instead of the configured timeout.
- Before acting on a provider reply, query `callback.permits` with `owner`
  (exact provider identity), `entry` (grant), optional entry `min_minor`,
  `target` (interface requirement) and `operation`. This checks the opening
  grants, provider and layers. The host must separately authorize the
  resource for this owner.
- `owner` takes [interface, major]. `hook_grants` takes a hook name and
  lists required grants without granting them. `slots` takes an app ID.
  `lease` takes [hook, interface, major, operation] and returns null or
  the current active flag and slot mask. Check again before each use.
- `record` submits one trusted SessionEvent to the installed monitor.
  `snapshot` reads it. The read-only service requires its own current grant
  on streaming.session major 1.
- `audit` reads bounded call history. No service payload is retained.
- Set `share_network` at open to share the audited network host across
  the graph and signed encoder. Loading a graph file also enables sharing.
  `network.audit` reads up to 1024 audit IDs, plugin IDs and reasons.
- `consumer` runs one verified consumer with signed, grants and optional
  media. This requires a database.
- `observer.start` takes a signed configuration directly. `observer.observe`
  takes a capture metadata Observation. `observer.stop` retires it.
  `observer.diagnostics` reads the process-wide bounded diagnostic
  history, which can include other sessions. Set `observer_sink` at open
  to receive queued `observer.diagnostic` callbacks with one Diagnostic
  each. The default sink writes to stderr. `observer.log` queues a trusted
  [owner, Diagnostic] and `observer.flush` flushes the selected queue.

Registration and lifecycle commands return JSON null on success. Invalid
messages and setup failures return a nonzero ABI status with a diagnostic.
Close on the opening thread. Provider retirement may outlive a timed-out
call, so keep callback code resident until its registration is released.

## Signed media on Linux

Use a private database. Verification, role-specific approval and runtime
device access are independent checks. Reviewing a selection grants nothing.

- `encoder.package` takes an absolute operator configuration path and reads
  the declared ID and drivers. Use the same path as
  `encoder_config` in the packages domain to select the update source. `encoder.from_config` takes an object with
  `config` (absolute path) and optional `playback`, verifies the package and
  returns its ID. Alternatively `encoder.bind` takes `signed`, optional
  `worker_account`, `media` and `playback`. Set playback true for PLAY.
  `encoder.review` returns the selected provider's privilege review.
- `encoder.attempt` starts an attempt with the pinned revision. Prefix the
  [encoder](encoder.md) methods `enumerate`, `resource_reuse`, `probe`,
  `open`, `submit`, `poll`, `control`, `readiness`, `output_due`, `drain`
  and `cleanup` with `encoder.`. Keep the encoder packet format, including
  binary frames and access units. `encoder.end` retires the attempt while
  retaining the pinned provider. `encoder.close` releases both.
- `processor.review` and `processor.open` take `signed`, `render_node`,
  `resource`, `format` (width and height) and optional `worker_account`.
  Use the identical assignment for review and open. `processor.process`
  accepts the [capture processor](capture.md) input and output DMA-BUF
  descriptions, `sequence`, `timestamp_ns` and `timeout_ms`. The returned
  decision governs use of the output. Supply fresh dedicated
  scratch buffers that will never reenter a shared capture pool. The
  optional fence descriptor is borrowed until the next process call,
  `processor.close` or handle close.
  Duplicate it before retaining it past that point.

## Sharing with trusted host adapters

Open with a shared `database` from packages or managers, or a `manager`
from managers, instead of a database path. A shared `network` supplies the
host and its existing audit recorder. Each deployment still
checks its own grants. Network audit capacity follows the supplied host.

After activation, export `graph` to keep the sealed registry and its
callbacks alive across trusted host adapters. Opening another broker with
this capability requires `{}`, no peer and no manager, database or network. It
inherits the exact caller, grants, timeout and PLAY. It can use service
calls and inspect routes, leases, call history and callback permissions.
It cannot configure the graph, launch workers or change monitor state.
Session hook attachment through extensions requires the moonlight caller,
no bound PLAY, and explicit grants for every enabled session hook and
participant. Keep callback code resident through the last release. The
host must retire every reference when the authenticated session ends.
