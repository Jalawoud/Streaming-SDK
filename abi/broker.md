# Session service broker

The `broker` domain requires `managers` on Linux or Windows. Keep the handle,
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
caller. Built-ins on this path receive no outbound service grants.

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
  `service.topic.latest`. Service-level failures remain in the JSON result.
  Inspect those results even after successful ABI completion.
- `owner` takes [interface, major]. `hook_grants` takes a hook name and
  lists required grants without granting them. `slots` takes an app ID.
  `lease` takes [hook, interface, major, operation] and returns null or
  the current active flag and slot mask. Check again before each use.
- `record` submits one trusted SessionEvent to the installed monitor.
  `snapshot` reads it. The read-only service requires its own current grant
  on vibeshine.session major 1.
- `audit` reads bounded call history. No service payload is retained.
- `consumer` runs one verified consumer with signed, grants and optional
  media. This requires a database.
- `observer.start` takes a signed configuration directly. `observer.observe`
  takes a capture metadata Observation. `observer.stop` retires it.
  `observer.diagnostics` reads the process-wide bounded diagnostic
  history, which can include other sessions.

Registration and lifecycle commands return JSON null on success. Invalid
messages and setup failures return a nonzero ABI status with a diagnostic.
Close on the opening thread. Provider retirement may outlive a timed-out
call, so keep callback code resident until its registration is released.
