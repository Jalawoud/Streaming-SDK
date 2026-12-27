# Security domain

Open `security` only in trusted host code. Use one endpoint for one verified deployment. The host authenticates the package, pins the exact bytes and resources, and verifies the operator decision before activation. Never expose the endpoint, policy, scope selection, delegation or approval controls directly to a worker. In-process native code retains OS privileges. See [SDK security](../host/security/README.md) for the underlying model.

## Review and activate

The default configuration grants nothing. Example configuration for a read operation follows.

```json
{"rules":[{"access":"ordinary","operation":{"interface":"example.document","major":1,"operation":"read"}}]}
```

Each rule requires an operation triple and one of `ordinary`, `admin`, `root_only` or `user_only`. Optional `combinations` contains SDK Combination records with id, action (`deny` or `confirm`), left and right operation arrays. Pass `available` a Request with level (`user` by default), required and optional operation arrays. The result is the reviewable intersection. Call `activate` once with independently approved operations.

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

For a serving provider, set `sandbox.services` true and `sandbox.scoped` to the expected Requirement with id, major and min_minor. This mode excludes direct file, peer, state and settings channels and disables raw stdio. Authenticate each inbound caller and verify its route before invoking `worker.exchange`. Supply origin (verified activation record), operation, payload (string) and a host-selected timeout_ms. The first exchange validates the scoped provider handshake. Each request binds a fresh call ID, the reviewed origin and the worker activation. The worker’s outbound service invocations must resolve that ID and pass a chain check. Return values use the SDK Completion with its decision and result. Timeout or transport failure revokes the worker. Broker callbacks can arrive on another thread while the host waits for a response. Use a bounded thread-safe callback.

Remaining integration limits include scoped layers, deferred submissions from worker-private RPC, GPU and encoder device channels, and native process startup. The separate host deferred API above is synchronous at submission and dispatch.
