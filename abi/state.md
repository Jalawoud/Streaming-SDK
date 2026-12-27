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
| `{"channel":"worker"}` | One-shot callback with SDK completion reporting |
| `{"channel":"stdio"}` | One-shot worker with stdin and stdout reserved for host RPC |
| `{"channel":"builtin","id":"demo","database":"/private/state.sqlite"}` | Trusted host with the `managers` feature. Omit `database` for an in-memory store |
| `{"channel":"broker"}` | Trusted host with a peer and an authenticated worker connection |

The **host** selects the database path and built-in ID. Never accept this open
configuration from a plugin or pass a host-owned endpoint to a worker.
Built-in initialization accepts an optional `initialize` array of
`{"key":"count","value":[49]}` entries. The SDK inserts absent records in one
initialization transaction. It preserves existing records on reopen.
Ordinary state, protected state, file aliases and settings have independent
worker permissions. Worker modes use existing SDK transports and host checks.
There is no fallback to a local database when a worker capability fails.

## Ordinary records

| Method | Request | Reply |
| --- | --- | --- |
| `get`, `delete` | `{"key":"x"}` | Bytes or null for get, null for delete |
| `put` | `{"key":"x","value":[0,255]}` | null |
| `list` | `{"prefix":""}` | Matching keys |
| `validate_batch`, `apply` | `{"checks":[{"key":"x","expected":null}],"changes":[{"Put":{"key":"x","value":[65]}},{"Delete":{"key":"old"}}]}` | null |
| `json.put` | `{"key":"x","value":{"count":2}}` | null |
| `json.get` | `{"key":"x"}` | `{"present":true,"value":{"count":2}}` |
| `json.update` | `{"key":"x","retries":2}` | Updated JSON value |

`validate_batch` checks limits and keys only. `apply` checks previous bytes
(null means absent) and applies all changes atomically. The SDK limits a key
to 256 bytes, one value to 1 MiB and a batch to 128 items and 2 MiB.
`json.update` calls the peer's `json.transform` with the same envelope as
`json.get`. Return the new value directly. Keep the transform pure. The SDK
retries only a confirmed conflict, with zero extra attempts by default.

## Configuration records

Call `config.bind` with `{"key":"prefs"}` to replace the current subscription.
`config.snapshot` returns `revision`, `value` and a `check` usable with
`apply`. Missing records start at revision 0 with value null.
`config.update` takes `{"revision":0,"value":{"level":3},"checks":[]}` and
returns the committed revision and value. Use the revision the editor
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

## Host broker

Create one broker handle per authenticated worker. Pass exactly one complete
SDK worker frame (four-byte big-endian length and payload) to
`broker.dispatch`. Return its raw reply frame on that worker's private
connection. For governed one-shot stdio set `"governed":true` at open. This
selects v2 frames and returns JSON with the framed `reply` as bytes and
`completion` as null or an SDK completion. Check the reported decision and
result before accepting success. Close after completion, malformed traffic,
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
