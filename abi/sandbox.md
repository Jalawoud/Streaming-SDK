# Supervised workers

Open `sandbox` from trusted Linux or Windows host code. Keep one handle per
deployment. The host verifies the package, authenticates the owner and obtains
the operator decision. Never expose this handle or its approval callbacks to a
worker, network request or web console. A worker sees only its selected channels.

## Isolated launch

1. Pass the [security configuration](security.md) under `policy`. Set
   `policy.sandbox` for the account, named files and peers, services, scoped
   interface, layer, state or settings. The other top-level options are
   `resources`, `reuse`, `refresh` and `native`.
2. Call `resources` with empty input. Review the operation candidates, host-only
   file paths and opaque deployment scope. When `scope` is non-null use that exact
   string in the approval. It includes the selection of private service,
   state and settings channels. Otherwise choose a nonempty deployment scope.
   The host registers allowed operations in `policy.rules` and can inspect the
   requested intersection with `available`. Call [`combinations.review`](security.md#review-and-activate)
   to preview the applicable restrictions before asking for approval.
3. Call `activate` with the same owner, scope, revision, request, approved
   operations and optional confirmed combination IDs used by `security`.
   For local supervision use `activate_local` with owner, scope and an optional
   `grants` snapshot containing level, revision and operations. Omitting the
   snapshot selects User revision 1 with no capabilities. Local approvals
   still pass host policy and exclude external refresh.
4. Call `spawn` with **empty** input. The trusted peer receives `sandbox.image`
   with the activation status. Return the exact verified executable bytes for
   that owner, scope and revision or fail the callback. The launcher takes no
   command, path, environment or argument list. Isolation failures never select
   native execution.
5. Validate the direct worker's protocol before `confirm`. Call `retire` to close
   the channels and start teardown. Closing the handle also revokes approval.

For example, a host with no file or device bindings can open with `{}`, then
use the following local activation before supplying its verified image.

```json
{"owner":"example.filter","scope":"seat-a"}
```

`select_account` accepts JSON null for the platform default or a Linux
`{"uid":1000,"gid":1000}` object. A Linux root host must explicitly configure
a non-root account under `policy.sandbox.account`. Windows requires the default
AppContainer identity. The account query does not change a deployment.

For isolated workers, `reuse` accepts `"independent"`,
`{"shared":"resource-key"}` or `{"after_release":"resource-key"}`. Use the same
key across all routes for a constrained resource. A release-dependent claim
remains blocked while the preceding worker is being reaped.

## Supervision and private channels

- `status` returns owner, scope, revision, level, snapshot, active and confirmed.
  `activation` reads that information from a started worker. `active` checks
  process approval. After retirement use `status` to inspect the revoked
  approval. Only `confirmed` reflects protocol validation.
- `allows` checks an operation triple. `check` accepts scope and operation and
  records the decision. `permits` accepts `{"kind":"worker","operation":"state"}`
  or kind `resolve` or `invoke` with an interface Requirement. Invocation also
  requires an operation. Discovery grants no invocation authority.
- Set `refresh` true to consult a durable approval store. The SDK calls
  `sandbox.refresh` with status during launch and supervision. Return JSON true
  only for this exact live deployment. False, failure and malformed replies
  withdraw the approval permanently. `refresh` also runs explicitly on request.
  `revoke` withdraws approval immediately. Callbacks can run concurrently on
  SDK threads and must be bounded, thread safe and independent of the handle.
- `write` queues up to 65536 bytes. `close_input` closes stdin after queued
  writes. Poll `read` for an output chunk. Empty means idle. EOF returns an
  error. The host owns direct framing, deadlines and completion checks.
- Scoped providers and layers use `exchange` with origin, operation, payload
  and timeout_ms. The SDK verifies their handshake before confirming.
  See the [security worker contracts](security.md#scoped-worker-exchanges) for
  private `security.*` callbacks, reported results and caller-chain checks.
  Raw I/O is unavailable on scoped and dedicated media channels.
- Set `resources.file_check` true for additional direct file authorization.
  `sandbox.file_check` receives activation and operation and must return JSON
  true immediately before access and again before read delivery. A failed
  check denies that operation. Scoped files use the live caller slot instead.
  Named peers are bound to exact approved addresses. `network_audit` returns
  the bounded transport audit.
- For Linux compatibility workers declaring only `network`, set
  `resources.network` to an array of PeerGrant records with name, transport
  and literal peer address. The reviewed scope pins every destination.
  Approving this operation enables the whole list, with no listening or
  wildcard grants. It cannot be combined with `policy.sandbox.peers` or scoped RPC.
- `resources.observer_error_replies` enables capture observer errors with an
  `observe` grant. `resources.stdio_settings` enables one-shot worker settings
  and completion framing with a `settings` grant.
- `audit` drains authorization decisions. `diagnostics` drains validated worker
  logs, warnings and failures including supplied audit IDs. Each retains the
  latest 256 entries and reports dropped entries.
- `retire` takes empty input for the SDK default or an object with
  `report_exit` and optional `timeout_ms` for a shared monotonic cleanup
  deadline. `report_exit` controls the warning for unsuccessful exits.
  The return value is observed success and code or null when no exit is
  observed. A cleanup warning does not establish successful exit.

## Linux device and media grants

Device selectors belong to `resources`. Register the corresponding
`vibeshine.worker` major 1 operations in host policy and include the exact
selectors and operations in the approval. A grant cannot create a missing
channel. The SDK rechecks the selected render node and installed libraries
during launch.

| Selector | Required grant and behavior |
| --- | --- |
| `gpu` | `gpu` selects a dedicated DRM render node such as `/dev/dri/renderD128`. |
| `encoder` | `encoder` accepts an SDK EncoderDevice with optional render_node and libraries. Omit render_node when selecting a separate GPU. An unavailable optional backend can produce a degradation warning and software fallback. |
| `encoder_channel` | `encoder` takes a positive timeout_ms. The SDK constructs separate private control and media sockets and validates the encoder handshake. |
| `processor` | User-only `process` takes render_node, format with width and height, and positive timeout_ms. It requires an eligible Intel i915 device and excludes GPU and encoder bindings. |

A software encoder channel configuration can look like this.

```json
{
  "policy":{"rules":[{"operation":{"interface":"vibeshine.worker","major":1,"operation":"encoder"},"access":"ordinary"}]},
  "resources":{"encoder_channel":{"timeout_ms":5000}}
}
```

After `spawn`, use the [encoder](encoder.md) worker payloads with an
`encoder.` prefix. Supported operations are descriptor, enumerate, probe,
handoff, open, submit, control, poll, output_due, drain, shutdown and cleanup.
For a processor use [capture](capture.md) `processor.process`. Its returned
fence is borrowed until the next processor request or retirement. Duplicate
it before keeping it longer. Revocation blocks dispatch and output release.

## Explicit full-trust launch

The `host-managers` build supports an already privileged host launching a
signed native provider or layer. Native execution has the host's machine
privileges. Broker grants govern broker calls only. The trusted host must
check its separate local startup approval, including any operator pin,
independently of the package and application configuration.

- Set `policy.sandbox.services` true and supply the expected `scoped`
  Requirement. Set `layer` true for a layer. Do not supply an isolated
  account, device, file, network or private storage binding.
- Set `native` to an object with a pinned publisher public key in
  `publisher_pem` and the 64 raw Ed25519 signature bytes in `signature`.
  Native workers follow the signed package's reuse declaration.
- Call `activate_native` with the reviewed `resources` scope, exact signed Root
  request, NativeApproval in `approval` and any required combination confirmations.
  On Windows `native_account` verifies the elevated identity.
- Call `spawn_native` with empty input. The peer must implement
  `sandbox.refresh` and return the **complete signed package** including its
  manifest from `sandbox.native_image` for this activation. The SDK verifies
  signature, owner, digest, declared request, granted subset and required drivers.
- The separate `sandbox.authorize_native` callback receives activation and
  request. After checking the independent operator decision, return an object
  with `approved` true, the exact scope and the exact NativeApproval as
  `approval`. Any mismatch stops launch. The platform launcher independently
  checks elevation and refreshes the approval before releasing the child.
