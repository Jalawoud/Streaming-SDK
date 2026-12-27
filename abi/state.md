# State, files and settings

Open the `state` domain. Each handle owns one temporary file namespace and one
optional configuration subscription. Use UTF-8 JSON for requests and replies
except for the worker frames below. A byte string is an array of integers in
0–255. A successful write returns JSON `null`. Use `{}` for a request without
arguments. Keep protected payloads out of logs and traces.

## Choose the connection at open

| Configuration | Purpose |
| --- | --- |
| `{}` or `{"channel":"local"}` | Temporary files, batch validation and schema operations only |
| `{"channel":"private"}` | Serving worker on Linux or Windows with a host-supplied private channel |
| `{"channel":"settings"}` | Linux or Windows worker with only the settings channel |
| `{"channel":"reader"}` | A host-provisioned settings reader supplied by a peer |
| `{"channel":"connection","diagnostics":true}` | A peer supplying a pre-authenticated worker RPC transport |
| `{"channel":"worker"}` | One-shot callback with SDK completion reporting |
| `{"channel":"stdio"}` | One-shot worker with stdin and stdout reserved for host RPC |
| `{"channel":"builtin","id":"demo","database":"/private/state.sqlite"}` | Trusted host with the `host-managers` feature. Without a path or a shared service, use an in-memory store |
| `{"channel":"keychain","id":"org.example.standalone-host"}` | Trusted macOS application using the `host-managers` feature |
| `{"channel":"protected","local_operator":true}` | Trusted local host with an explicitly shared protected store |
| `{"channel":"broker"}` | Trusted host with a peer and an authenticated worker connection |

The **host** selects the database path and built-in ID. Never accept this open
configuration from a plugin or pass a host-owned endpoint to a worker.
Built-in initialization accepts an optional `initialize` array of
`{"key":"count","value":[49]}` entries. The SDK inserts absent records in one
initialization transaction. It preserves existing records on reopen.

To reuse the host's existing storage, call `streaming_open_shared_v1` in
builtin mode with a `database` service from `packages` or `managers`, or a
`manager` service from `managers`. Supply only one, with no path. A manager
also preserves live settings registrations. The scoped endpoint cannot
re-export a manager or database. For conditional migrations, use
[packages](packages.md) method `database.initialize_builtin` with `get` and
`put` steps or the scoped `database.step` callback before opening state.

On macOS, keychain mode opens the host application's namespace on the
current user's local Keychain. Use a stable application ID from trusted
configuration. The ID scopes records and macOS enforces access to each
item. Only share this handle with code approved for all of those records.
Use `secret.get` and `secret.exchange` for protected values. Ordinary
state operations are unavailable on a Keychain handle.

For a local protected endpoint, pass a protected store capability exported
by the authorized packages endpoint via `streaming_open_shared_v1`. The
`local_operator` flag alone cannot open a store. No identity, filesystem
path, or unprotected record namespace is accepted in this mode. The
capability remains scoped to its host-selected namespace and cannot be
re-exported.

In connection mode the SDK passes one entire worker frame to
`connection.exchange`. Return exactly one framed reply. The SDK serializes
exchanges and retires the connection on a transport or framing error.
Diagnostics go to stderr by default. With `diagnostics` enabled,
`connection.diagnostic` receives an SDK diagnostic as JSON and returns empty.
This channel provides state, protected state, aliases and peer edits. For
read-only settings use reader mode. The `settings.read` callback receives
null and returns a snapshot with `revision` and `values`, or the tagged SDK
settings result `{"Ok":<snapshot>}` or `{"Err":"Unavailable"}`.

Ordinary state, protected state, file aliases and settings have independent
worker permissions. Worker modes use existing SDK transports and host checks.
There is no fallback to a local database when a worker capability fails.

## Ordinary records

| Method | Request | Reply |
| --- | --- | --- |
| `get`, `delete` | `{"key":"x"}` | Bytes or null for get, null for delete |
| `put` | `{"key":"x","value":[0,255]}` | null |
| `list` | `{"prefix":""}` | Matching keys |
| `validate_key` | `{"key":"x","prefix":false}` | null on success. Set prefix true to allow an empty prefix |
| `validate_batch`, `apply` | `{"checks":[{"key":"x","expected":null}],"changes":[{"Put":{"key":"x","value":[65]}},{"Delete":{"key":"old"}}]}` | null |
| `json.put` | `{"key":"x","value":{"count":2}}` | null |
| `json.get` | `{"key":"x"}` | `{"present":true,"value":{"count":2}}` |
| `json.update` | `{"key":"x","retries":2}` | Updated JSON value |

`validate_batch` checks limits and keys only. `apply` checks previous bytes
(null means absent) and applies all changes atomically. The SDK limits a key
to 256 bytes, one value to 1 MiB and a batch to 128 items and 2 MiB.
`json.update` calls the peer's `json.transform` with the same envelope as
`json.get`. Return the new value directly. Keep the transform pure. The SDK
retries only a confirmed write conflict, with zero extra attempts by default.
To report typed errors, pass `"reported":true` on `json.update` or
`config.edit`. Return `{"Ok":<replacement>}` or `{"Err":"InvalidValue"}`
from the transform. A transform error aborts the update before any write.

## Configuration records

Call `config.bind` with `{"key":"prefs"}` to replace the current subscription.
`config.snapshot` returns `revision`, `value` and a `check` usable with
`apply`. Missing records start at revision 0 with value null.
`config.update` takes `{"revision":0,"value":{"level":3},"checks":[]}` and
returns the committed revision and value. For a read-modify-write callback
use `config.edit` with the same arguments except `value`. The peer receives
the current JSON value as `config.transform` and returns its replacement.
Both calls perform revision and additional checks in the SDK.
Use the revision the editor
observed. Omitting it skips the editor revision check. Extra checks apply only
on a change. `config.changed` consumes a coalesced local notification and
returns a boolean. Read a fresh snapshot to observe another handle's writes.

## Files and protected records

| Method | Request | Reply |
| --- | --- | --- |
| `files.write` | `{"area":"temporary","name":"x","data":[0,255,42]}` | null |
| `files.read`, `files.remove` | `{"area":"temporary","name":"x"}` | Bytes or null for read, null for remove |
| `files.list` | `{"area":"data"}` | Relative names |
| `alias.read`, `alias.write` | `{"name":"report"}`, add `"data":[65]` for write | Bytes for read, null for write |
| `secret.get` | `{"key":"token"}` | Bytes or null |
| `secret.exchange` | `{"key":"token","expected":null,"value":[65]}` | null |

The areas `data` and `cache` use the ordinary store. `temporary` is discarded
on close. Virtual names never resolve to OS paths. Aliases refer to separately
granted host files through the private worker channel. Protected exchanges
require both `expected` and `value`. Use explicit null for absence or deletion.

## Settings

* `settings.from_fields` takes `{"title":"Sound","fields":[{"kind":"boolean","key":"enabled","label":"Enabled","default":true}]}`
  and returns a validated SDK schema with console components.
* `settings.default` takes one field object and returns its validated default.
  `settings.accepts` takes `{"field":…,"value":…}` and returns a boolean.
* `settings.decode` takes a snapshot and returns just its values object.
  `settings.get` takes `{"snapshot":…,"key":"enabled"}` and requires that key.
* `settings.peer_grant` takes `{"interface":"example.audio","major":1,"key":"enabled"}`
  and returns an operation descriptor. Only the host can approve a grant.
  `settings.peer_field` takes an operation string and returns its validated
  setting key or null. `settings.peer_default` tests a peer edit policy string.
* `settings.validate` takes the schema itself. `settings.validate_edits` and
  `settings.effective` take `{"schema":…,"values":{}}`. Validation returns
  null. Effective values include defaults for missing fields.
* `settings.register` takes `{"schema":…,"peer_edits":"deny"}`. Choices are
  `allow` (default), `admin_only` and `deny`. `settings.snapshot` returns
  the owner's `revision` and `values`.
* `settings.peer` takes `{"interface":"example.audio","major":1,"key":"enabled","change":"revision"}`.
  For an edit, replace `change` with `{"set":{"revision":1,"value":false}}`.
  The broker checks the per-field operation. Replies are `{"revision":1}`
  or `"conflict"`. A peer cannot use this operation to fetch settings values.

## One-shot worker execution

In worker mode call `worker.run` once with the callback input. The peer
receives `worker.run` inside the SDK worker lifecycle. Use a separate stdio
handle for state access during that callback. Return a completion such as
`{"result":true,"decision":{"disposition":"Fulfilled"}}` after observing
success. Supply the full SDK explanation for fallback or failure. A missing
decision, contradictory result or invalid callback becomes an explained
local failure. The SDK reports the completion to a cooperating host.
Check the returned completion's `result` before setting the process exit
status. The call succeeding only means a completion is available.

A stdio endpoint also offers `worker.supports_reported_invocation` to query
the host's support for reported interface calls.

During `worker.run` the peer may call `streaming_service_v1` on the invoking
thread for these scoped services. The SDK owns the worker lifetime and
releases resources on retirement. Worker names follow SDK launch identifiers.

| Service | Input and output |
| --- | --- |
| `worker.cancelled` | Empty input, return the SDK cancellation boolean |
| `worker.reserve` | `"independent"`, `{"shared":"name"}` or `{"after_release":"name"}`. Return null |
| `worker.log` | SDK diagnostic for the host-bound worker logger. Return null |
| `worker.defer_cleanup` | A JSON label string. At retirement `worker.cleanup` receives the label and returns null or `{"reason":"…","audit_id":7}` |
| `worker.spawn_helper` | `{"name":"jobs","capacity":4}`. Return null. Each of up to 16 helpers has 1–1024 queued jobs |
| `worker.send.jobs` | Substitute a live helper name. Submit raw job bytes without blocking. The peer receives `worker.work.jobs` on a helper thread and can query `worker.cancelled` |

## Host broker

Create one broker handle per authenticated worker. Pass exactly one complete
SDK worker frame (four-byte big-endian length and payload) to
`broker.dispatch`. Return its raw reply frame on that worker's private
connection. For governed one-shot stdio set `"governed":true` at open. This
selects v2 frames and returns JSON with the framed `reply` as bytes and
`completion` as null or an SDK completion. On completion, pass that object
to `broker.check_completion` to validate the decision and obtain the boolean
worker result before accepting success. Close after completion, malformed traffic,
revocation or disconnect. A lost acknowledgement never proves rollback.

Bind the verified caller and connection lifetime to the host peer context.
The SDK calls `broker.active` with null after decoding and `broker.allows`
with one of `{"worker":"state"}`, `{"resolve":<requirement>}` or
`{"invoke":<requirement>,"operation":"name"}`. Return JSON true only for a
current, verified permission. Missing or malformed checks fail closed. Recheck
authorization after waits and validate any `call` token against this exact
connection and active invocation. An opaque token establishes no identity.

Other peer methods return an SDK result such as `{"Ok":[65]}`,
`{"Ok":null}` or `{"Err":"Unavailable"}`. Use the corresponding SDK
StateError, settings Error or InterfaceError variant for failures.

| Peer method | Input and successful value |
| --- | --- |
| `broker.get`, `broker.list`, `broker.apply` | Ordinary record formats above. Host applies checks and writes in one transaction |
| `broker.secret.get`, `broker.secret.exchange` | Protected record formats above. Host selects a separate protected store |
| `broker.alias.read`, `broker.alias.write` | Alias formats above with optional `call` correlation. Host owns the alias mapping |
| `broker.settings.register`, `broker.settings.snapshot` | Registration as above, or null for snapshot. Host enforces the owner's peer edit policy |
| `broker.resolve` | `call` and `interface` requirement, returning an SDK descriptor |
| `broker.invoke`, `broker.invoke_reported`, `broker.defer`, `broker.run_deferred` | `call`, `interface`, `operation`, `input`. Input is a payload string or a deferred ID for run. Return encoded string, reported completion, deferred ID or reported completion respectively |

Host callbacks must enforce the same service and storage quotas, provider
decisions and live approvals as a native host. Store deferred requests and
their grants on the host, tied to this connection. Never trust an operation
or callback-supplied identity to authorize itself.

## Failure handling

Invalid shapes, keys, schema constraints and SDK batch limits return
`STREAMING_INVALID`. Conflicts, missing grants and backend failures return
`STREAMING_FAILED` with a diagnostic. Re-read a record before deciding to
retry. Unknown operations return `STREAMING_UNSUPPORTED`. A broker denial is
encoded inside the SDK worker reply. Send it to the worker unchanged.
