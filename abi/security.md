# Security domain

Open `security` only in trusted host code. Use one endpoint for one verified deployment. The host authenticates the package, pins the exact bytes and resources, and verifies the operator decision before activation. Never expose the endpoint, policy, scope selection, delegation or approval controls directly to a worker. In-process native code retains OS privileges. See [SDK security](../host/security/README.md) for the underlying model.

## Review and activate

The default configuration grants nothing. Example configuration for a read operation follows.

```json
{"rules":[{"access":"ordinary","operation":{"interface":"example.document","major":1,"operation":"read"}}]}
```

Each rule requires an operation triple and one of `ordinary`, `admin`, `root_only` or `user_only`. Optional `combinations` contains SDK Combination records with id, action (`deny`, `confirm` or advisory `warn`), left and right operation arrays. Pass `available` a Request with level (`user` by default), required and optional operation arrays. The result is the reviewable intersection.

To preview combination rules, call `combinations.review` with a `grants`
array of proposed operations and an optional `confirmed` array of rule IDs.
The reply lists `matches` in configuration order, each with `id` and `action`.
A rule matches when at least one operation on each side is selected.
`satisfied` is true only when no deny rule matches and each matching confirm
rule is confirmed exactly once with no other confirmations. This preview
checks combination rules alone. It grants no authority and stores no
confirmations. Obtain actual confirmations from the operator.

Call `activate` once with independently approved operations. Activation
checks the request, access levels and combination rules again.

```json
{
  "owner":"example.reader","scope":"seat2","revision":1,
  "request":{"required":[{"interface":"example.document","major":1,"operation":"read"}]},
  "approved":[{"interface":"example.document","major":1,"operation":"read"}]
}
```

For already verified native startup metadata use `activate_native` with scope, request and the SDK NativeApproval in `approval`. Both operations accept an optional `confirmed` array of combination IDs, return true on success and reject a second activation. Native approval cannot launch an isolated worker.

| Method | Input and behavior |
| --- | --- |
| `check` | Supply scope and operation triple in `operation`. Returns a JSON string, one of `granted`, `wrong_scope`, `unapproved`, `revoked`. Only granted authorizes the immediate effect. |
| `dispatch` | Same plus JSON `payload`. On grant, calls peer `security.dispatch` with owner, scope, revision, operation and payload, returning its raw reply. Denials fail before callback. Reserved worker operations are excluded. |
| `status` | No input. Returns owner, scope, revision, level, operations, active, granted and denied counters for the primary activation. |
| `audit` | No input. Drains up to 256 recent decisions and the dropped count. Keep entries private. Includes intermediate owners and delegation, excludes payloads. |
| `revoke` | No input. Irreversibly retires approval. Closing also revokes. Previously completed effects cannot be undone. |

Invalid JSON and lifecycle misuse fail the ABI call. Review, dispatch and worker failures produce a failed status with a diagnostic. Fail closed on any error. A granted count records an authorization check, independent of whether the provider succeeds.

## Synchronous nested calls

For a host-selected, already authenticated route, call `chain.enter` with entry (operation triple), receiver (another verified isolated activation record as above) and timeout_ms. The host must check the receiving route and provider identity before entering. Keep every layer on the stack until completion. Use `chain.check` with scope, operation and floor (an access string) immediately before the effect. Ordinary check and dispatch are unavailable on this stack. Only the trusted host may authorize an exact exception via `chain.delegate` with scope and operation. `chain.revoke` revokes the current receiver. `chain.complete` or `chain.cancel` pops one call and returns the remaining depth. Completing an expired call pops it and fails. This stack is for synchronous calls only. Do not use it to correlate asynchronous sandbox traffic.

## Linux and Windows workers

Optional `sandbox` configuration accepts account (Linux uid and gid), files (FileGrant records with name, absolute path and access), and services (default false). Limit files to dedicated existing data files under operator control. Before activation, call `worker.resources` and register the corresponding exact file operations in rules. If files or peers are present use the returned pinned scope for approval and activation. Recheck the reviewed deployment before launching.

* `worker.spawn` takes the raw verified executable bytes and starts a supervised isolated process. The host checks its handshake before `worker.confirm`. `worker.active` reflects approval liveness, not worker readiness.
* `worker.write` queues up to 65536 raw bytes per call. Success confirms queuing only. The bounded four-item queue rejects excess writes. `worker.close_input` closes stdin after queued writes. Poll `worker.read` for raw bytes. Empty success means no data yet. EOF returns a failure with "output closed".
* `worker.retire` stops the process and returns an observed exit record (success and code) or null. Revocation also triggers retirement.
* With services enabled, the peer must handle calls from sandbox broker threads. `security.resolve` takes an SDK Requirement and returns a Descriptor. `security.invoke` receives owner, scope, revision, interface (Requirement), operation name and payload string. Return raw UTF-8 per the interface contract. Bind each callback to its actual target and independently validate every payload. Enable scoped mode below for workers that serve other callers.

## Host deferred calls

During a direct `chain.enter` invocation use `chain.defer` with scope, operation, timeout_ms and the complete JSON payload including the precise target. Only the host may submit. Match the exact origin, entry, receiver, effect and resource against separate operator policy. The peer receives `security.defer_approve` with these inputs, origin, origin_scope, origin_revision, receiver, revision and entry. Return JSON true only after verification. The SDK checks the receiver’s Admin authority and exact grant. A per-connection queue holds up to 32 operations with a 1 MiB submission limit each. A returned 16-byte JSON array identifies the job.

After successful completion, pass that array to `chain.run_deferred` on the same endpoint outside any call. The peer receives `security.defer_recheck` with the original request. Revalidate durable approvals and the resource and return JSON true to continue. `security.defer_dispatch` receives the pinned request and supplies the raw reply. Dispatch consumes the job even on failure. Cancellation, expiry, revocation or endpoint closure invalidate it.

## Additional sandbox resources

* `sandbox.peers` takes PeerGrant records with a name, transport (`udp` or `tcp`) and literal peer socket address. Include the full mapping from `worker.resources` in approval. Provisioning selects only approved destinations, and each socket checks activation liveness at I/O. `worker.network_audit` reads the bounded transport audit with audit IDs, plugin and reason. In-flight I/O may take until the host socket timeout to return.
* Set `sandbox.state` or `sandbox.settings` to true to attach private host callbacks. Register and approve the corresponding worker operations independently. Each callback receives owner, scope, revision and args. Return the SDK Result encoding such as `{"Ok":null}` or `{"Err":"Conflict"}`. Missing callbacks, invalid replies and revocation deny access.
* `security.state.get` takes key and returns optional bytes. `security.state.list` takes prefix and returns matching keys. `security.state.apply` takes SDK checks and changes. Perform the checks and commit the changes in a single durable transaction scoped to the verified owner. Recheck live approval before commit.
* `security.settings.publish` takes schema and peer_edits. Enforce the declared opt-out in the host. `security.settings.snapshot` takes empty args and returns the SDK Snapshot. These capabilities never grant protected storage.

## Scoped worker exchanges

For a serving provider, set `sandbox.services` true and `sandbox.scoped` to the expected Requirement with id, major and min_minor. This mode disables raw stdio and excludes peer, state and settings channels. Each named file operation also has to pass the live chain check in the worker call slot, including the caller’s grant. Authenticate each inbound caller and verify its route before invoking `worker.exchange`. Supply origin (verified activation record), operation, payload (string) and a host-selected timeout_ms. The first exchange validates the scoped provider handshake. Each request binds a fresh call ID, the reviewed origin and the worker activation. The worker’s outbound service invocations must resolve that ID and pass a chain check. Return values use the SDK Completion with its decision and result. Timeout or transport failure revokes the worker. Broker callbacks can arrive on another thread while the host waits for a response. Use a bounded thread-safe callback.

Set `sandbox.layer` true for a scoped layer. The SDK verifies the v4 layer handshake, enforces a single continuation and preserves the downstream decision. On forwarding the peer receives `security.forward` with origin, receiver, interface, operation and updated payload. Authorize the next provider and resource independently, and preserve the authenticated origin. Return an SDK ReportedCall of a string carrying JSON. This is also the reply format of `security.invoke_reported`, which accepts the same fields as `security.invoke`. Reported calls use an outer Result for transport or authorization and an inner Completion with result and decision. The SDK validates the decision against the result.

A serving worker can submit a deferred operation through its private SDK service channel. The trusted callback `security.worker.defer_approve` receives origin, origin_scope, origin_revision, entry, receiver, revision, scope, interface, operation and payload. Check the exact route and resource against separately approved policy before returning the lifetime in milliseconds, or null to deny. The job is scoped to that receiver’s private connection. It can run once after successful completion and only when the slot is idle. The broker rejects mismatched operations and version selectors. Return JSON true from `security.worker.defer_recheck` only if the original approvals, target and operation are still valid. The `security.worker.defer_dispatch` callback gets the original arguments and returns a ReportedCall. Every callback must finish before its host deadline and recheck any delayed effect.

## Additional host checks

- `settings.access` takes owner, minimum (user, admin or root), and edits (allow, admin_only or deny). It returns an access floor or null. `permits_service` takes the verified owner, configured routes, an interface Requirement and an optional operation name. Omit the operation only for discovery. `permits_edit` also requires the concrete operation and a target matching the settings.access input. The provider owns its live field policy. Recheck it immediately before committing.
- `client.permits_action` checks target, action and frame_observer using SDK wire types. Use the original host-bound route. `session.narrow` takes a StreamInfo in stream, a Scope in scope, the current slots mask, and optional authenticated client and seat strings. Null excludes the whole attempt. Zero excludes gamepad plans only. Never source these identities from plugin messages.
- `lease` takes the same request as check. A denial returns null. Keep the numeric result beside the authorized resource and pass it to `lease.active` before use. A lease does not authorize another operation or scope.

## Guarded callback registrations

Use exact `streaming.callback` major 1 grants. The supported point strings are `client.capability`, `client.device_status`, `client.desktop`, `session.prepare`, `session.event`, `stream.application`, `stream.capture`, `stream.encoder`, `stream.audio`, `stream.input` and `stream.feedback`. `callbacks.permits` and `callbacks.append` take one point string. Append registers the peer at `security.hook.<point>` only if granted. `callbacks.run` accepts point and data (byte array). The handlers take and return raw bytes in registration order. The host selects and validates the data for each entry point. Withdraw the group independently via `callbacks.revoke`. Revoked hooks pass through unchanged.

Use `callbacks.prepare` with StreamInfo and `callbacks.event` with SessionEvent to call the guarded session listener. The peer receives `security.prepare` or `security.event` with that SDK input and returns a Completion of Result, with a StreamPlan or null on success. The SDK supplies an empty plan or event acknowledgement when the corresponding entry is denied.

## Chain inspection and contributors

`chain.status` returns participants, entry operations, reviewed flags, levels, remaining deadline and liveness. `chain.delegated` checks an exact operation triple. With refresh true on chain.enter, the initial origin and each opted-in receiver bind a `security.refresh` callback receiving owner, revision, scope, operations and level. Return true only for the same durable review. `chain.refresh` checks current live reviews.

`chain.contributed` evaluates a one-shot effect with the complete source path. Supply effect in chain.check format and sources in order. Each source has entry and source. For a reviewed participant pass `{"reviewed": <activation>}` in source. For a configured participant pass `{"configured":{"owner":"example.other","routes":[]}}`. The active receiver remains the actor. The contributors can restrict access and clear any delegated exception. Configured participants have ordinary user authority only. Include all upstream contributors when checking the final operation.
