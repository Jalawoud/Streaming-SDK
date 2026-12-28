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

## Local checks, discovery and helper calls

* `requirement.validate` validates and returns a requirement. `method.validate`
  accepts the same input as `call` and returns its requirement after checking
  the operation and encoded payload size. `error.reason` maps a JSON error
  name such as `"Denied"` to its SDK explanation.
* `hook.method` takes `name`, `interface` and `operation`. It returns a
  participant method suitable for `available` or `call`. `hook.value` takes
  one complete hook answer. It returns `{"present":true,"value":null}` for
  a confirmed null result and `{"present":false}` for an unconfirmed reply.
* `catalog.discover` takes a positive integer descriptor limit. It reads
  ordered pages and returns an array of SDK results through the first error.
  For incremental reads use `catalog.list`.
* `scope.current` (empty input) returns the current correlation ID or null.
  To transfer a still-active call to a helper thread, open a separate endpoint
  there and pass the ID to `scope.run`. It invokes the `scope.run` callback
  with JSON null and returns its bytes, restoring the previous scope even on
  failure. The host binds the ID to a live private channel and grants.
* `provider.dispatch` is for trusted local adapters. Supply a `descriptor`,
  `operation` and `input`. The `worker.authorize` callback must grant a caller
  without a scoped ID. The router invokes `provider.call` and returns the same
  reported shape as `worker.exchange`.

## Typed layer

Call `layer.serve_method` with a descriptor naming one or more operations.
The `layer.handle` callback receives the same fields as `layer.before`.
Use its `operation` field to select the handler. The SDK rejects unlisted
operations before invoking the callback. Each invocation has an independent
continuation. During the callback, use the scoped C service `original` with empty input or
`forward` with replacement JSON. The single-use service returns an SDK result
containing a decoded JSON value. Return `"relay"` to preserve the exact
downstream wire payload and decision, or `{"return":completion}` to supply
a local decision and reply. A callback cannot forward twice or retain the
continuation.

## Virtual screen metadata

`observer.serve` takes empty input and invokes `observer.observe` for capture
metadata received on dedicated worker stdio. The callback returns a completion
with `{"Ok":null}` and Fulfilled on receipt or a failed result with a matching
failure explanation. Use an unscoped, non-layer transport for
`streaming.virtual-screen.capture-observer` major 1. Authorize `observe` only
for the verified `vibeshine-core` caller. `observer.exchange` accepts an
observation such as
`{"attempt":7,"source":{"connector":1},"event":{"stage":"before"}}`
and checks the acknowledgement. `observer.exchange_reported` returns the
result, decision and optional violation for diagnosis. Treat a non-null
violation as unconfirmed. These operations carry no frame pixels.

For a worker that needs initialization and teardown callbacks, open with
`{"lifecycle":true}`. The SDK invokes `worker.initialize` before acknowledging
registration and `worker.cleanup` at retirement, including after a partial
initialization failure. Both callbacks receive JSON null and report failure
via callback status. During initialization the same scoped `worker.*`
services listed below are available on the actual provider, layer or observer
context. The legacy `cancelled` name aliases `worker.cancelled` during this
callback. A reservation lasts through retirement. Named cleanup callbacks
run in reverse registration order before the final `worker.cleanup(null)`,
including when initialization fails.

## Serialized requests

For adapters that need exact text, use `invoke_raw`, `invoke_reported_raw`,
`defer_raw` or `run_deferred_raw` with the same route and receipt fields.
The `input` field is a serialized string, e.g. `"[ 1 , 2 ]"`, and successful
response payloads remain strings. `worker.encode` serializes a JSON value to
bounded text. `worker.decode` takes an invocation with `caller`, `operation`
and `payload` and decodes the payload locally. Decoding cannot supply identity
or authorize a dispatch.

## UTF-8 worker transport and local router errors

Use `worker.exchange_raw` on a trusted transport for UTF-8 payloads that
must retain their exact text, including whitespace, embedded NULs or non-JSON
content. The envelope stays JSON. For example, send
`{"operation":"read","input":"plain text\n"}`. Authorization and forwarding
callbacks receive `raw:true` and the exact input string. They must enforce
the same grants as typed exchanges. The payload and successful reply each
have the SDK's 64 KiB UTF-8 limit.

* `provider.serve_raw` uses the regular descriptor and lifecycle options.
  Its `provider.call_raw` callback receives a string input and returns a
  completion whose successful value is a string. The SDK worker protocol
  still maps handler failures to ProviderFailed when crossing the pipe.
* `layer.serve_raw` invokes `layer.before_raw` and `layer.after_raw`.
  Forward replacements and successful replies must be strings. Original
  forwarding and transparent relay preserve the text and existing decision.
* `provider.dispatch_exact` is for trusted local **typed** routing. Supply
  serialized JSON in the input string. The SDK router decodes it and invokes
  `provider.call`. The returned completion retains the original interface
  error (e.g. Busy), without an outer result or worker-error conversion.
  Descriptor, operation, size and authorization checks still run first.

### Domain failures inside a raw reply

For `provider.call_raw` and the `return` action of `layer.before_raw` or
`layer.after_raw`, a completion may include a boolean `observed_success`.
Omit it when `Ok` means success and `Err` means failure. Set it to false
when a valid reply reports a refused operation. For example, a release
method may return the serialized boolean `false` for an unknown handle.

```json
{
  "result": {"Ok": "false"},
  "observed_success": false,
  "decision": {
    "disposition": {"Changed": "FailOperation"},
    "explanation": {
      "operation": "display.release", "action": "FailOperation",
      "warning": "Could not release the display", "reason": "Unknown handle",
      "outcome": "The display was left unchanged."
    }
  }
}
```

Failure requires a valid `FailOperation` explanation. An `Err` result cannot
report success. The observation stays local to the callback. Worker frames
carry the original result and decision. On `worker.exchange_raw` the host
checks the decision and requires a failure explanation for any `Err`.
The typed recipient must decode an `Ok` reply and check the decision against
its actual effect, for example with [outcome.check](diagnostics.md).
Typed callbacks keep the ordinary `Ok` and `Err` rules.

### Callback services

Within `provider.call`, `provider.call_raw`, `observer.observe`, `layer.handle`,
and the layer before and after callbacks (including raw), use the same scoped
`worker.cancelled`, `worker.log`, `worker.reserve`, `worker.defer_cleanup`,
`worker.spawn_helper` and `worker.send.<name>` services as a
[state worker](state.md). Helper lookup is local to the active callback.
Registered cleanup runs on the owning SDK scope. A named cleanup receives
its label, distinct from the optional lifecycle cleanup with a null input.
