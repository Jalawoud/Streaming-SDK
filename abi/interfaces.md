# Versioned interfaces

The `interfaces` domain uses JSON, except for the raw pipe callbacks below.
A requirement looks like `{"id":"acme.math","major":1,"min_minor":0}`.
A descriptor looks like `{"id":"acme.math","major":1,"minor":2,"operations":["inc"]}`
and may include `client_crate`. Use `descriptor.validate` with the descriptor as
input to validate and return it locally.

## Calling the broker from a worker

Open with `{}` to use the private host-granted channel on Linux or Windows.
A worker that owns its stdio RPC channel may instead open with
`{"channel":"stdio"}`. Calling this outside an appropriate worker can block.
The existing host still enforces caller, version and per-operation grants.

| Method | Input |
| --- | --- |
| `catalog.list` | `null` initially, then the previous page's last `[id,major]` |
| `resolve` | requirement |
| `available`, `call`, `call_reported`, `defer` | `{"interface":{"id":"acme.math","major":1,"min_minor":0},"operation":"inc","input":41}` |
| `run_deferred` | Same interface and operation, with `id` set to the 16-byte array receipt from `defer` |
| `hook.available`, `hook.broadcast`, `hook.chain` | `{"name":"sample","input":41}` |
| `topic.publish`, `topic.latest`, `topic.next` | `{"name":"sample","input":41,"after":0}` |

Omitted inputs default to null. Use JSON values matching the target schema.
The SDK enforces its 64 KiB method, 2 KiB contribution and 8 KiB event limits.
SDK replies preserve `{"Ok":value}` or `{"Err":"Denied"}` and other InterfaceError
variants. Reported and deferred execution place a completion inside the outer
success, for example `{"Ok":{"result":{"Ok":42},"decision":{"disposition":"Fulfilled"}}}`.
Hooks retain each participant's reply and decision. Read `topic.next` as
`{"after":5,"result":{"Ok":{"event":{"publisher":"app","sequence":5,"payload":42},"missed":2}}}`.
Save the returned cursor even on an invalid event payload. An idle read returns
an inner null. ABI errors cover malformed input, unavailable channels, and
local dispatch failures. Never retry a failed exchange automatically.

## Serving from a dedicated worker process

Open with `{}` and a callback. Call `provider.serve` or `layer.serve` with the
descriptor. Both claim stdin/stdout and block until EOF (success returns null)
or transport failure. Use a separate private handle for broker calls made
synchronously during the callback, preserving the worker scope on that thread.

* `provider.call` receives `{"caller":"verified","operation":"inc","input":41}`.
  Return a completion such as `{"result":{"Ok":42},"decision":{"disposition":"Fulfilled"}}`.
  Changed outcomes must use the SDK Decision and Warning schema with a valid
  explanation, action and any applicable audit ID. Keep warnings log-safe.
  Missing or contradictory decisions fail the operation.
* `layer.before` receives the same request. Return `"original"` to forward
  the exact payload, `{"forward":42}` to replace it, or `{"return":completion}`
  to answer directly. The next handler runs at most once.
* After forwarding, `layer.after` receives caller, operation and `result`
  (success contains a serialized JSON string). Return `"relay"` to preserve
  bytes and decision or `{"return":completion}` to replace the result. A
  recovery requires its own explanation.

## Hosting a worker on an existing private channel

Only a trusted host should open a transport endpoint. Supply one callback
per connection and config such as
`{"transport":{"interface":{"id":"acme.math","major":1,"min_minor":0},"layer":false,"scoped":true}}`.
Open reads and validates the actual worker handshake. `worker.descriptor`
returns it. `worker.exchange` accepts `{"operation":"inc","input":41}`.
The host owns the process, pipe lifetime, timeout and approval policy.

* `worker.read` receives the requested length as decimal ASCII. Return up
  to that many raw bytes, empty only on EOF. `worker.write` must write all
  supplied bytes. `worker.flush` flushes them. Signal pipe errors through
  the callback status. Discard the channel after a transport failure.
* `worker.authorize` receives descriptor, operation and input before any
  request is written. Check the verified provider, caller and operation grant.
  Return null to deny, or `{"caller":"verified","id":[...]}` with a fresh
  host-issued 16-byte array for scoped exchanges. Omit id for unscoped ones.
* For layers, `worker.forward` receives the same fields, approved caller and id
  and the forwarded input. Recheck grants on the original route. Return the
  same result shape as `worker.exchange`, e.g.
  `{"Ok":{"result":{"Ok":"42"},"decision":{"disposition":"Fulfilled"}}}`.
  Here the innermost payload is serialized JSON text as on the worker wire.
