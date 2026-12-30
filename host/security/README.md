# Optional host security

Applications use the [C API](../../abi/README.md) or a language binding. The ABI feature `host-api` includes [`security`](../../abi/security.md) for authorization and, on Linux and Windows, [`sandbox`](../../abi/sandbox.md) for worker supervision. In Rust, use [`streaming-sdk`](../../abi/bindings/rust/README.md) and open these domains with `Endpoint::open_with` when you need callbacks.

Keep both handles in the trusted host. For one verified deployment, open `security` with host rules, call `available` to review a request and `activate` with the operator's approvals. Use `dispatch` to check the operation and scope before the host callback runs. Call `revoke` to withdraw access. For an isolated worker, follow the [sandbox launch sequence](../../abi/sandbox.md#isolated-launch), including the resource review before activation.

## Rust implementation crates

The following examples show how the host implements these operations. The two crates can also be built independently. Plugins cannot turn off checks on their connection.

| Host needs | Add from the same SDK checkout |
| --- | --- |
| Authorization for existing dispatch code | `streaming-security` in `host/security/` |
| Isolated executable workers | `streaming-sandbox` in `host/sandbox/` |
| Supervision with live authorization | Both crates, with the sandbox's `security` feature |

With the SDK checked out at `sdk/`, use these paths for the implementation crates. If your project uses a Cargo workspace, add the checkout to its `exclude` list.

```toml
[dependencies]
streaming-security = { path = "sdk/host/security" }
streaming-sandbox = { path = "sdk/host/sandbox", features = ["security"] }
```

The client runtime and plugin manager set `default-features = false` on
`streaming-security`. Both roles use the same grant checks, revocation,
delegation and worker contracts. The default `host-policies` feature also
provides route effects, service callbacks, peer settings and session policy.

## Authorize a call

The host authenticates the package, selects its resources and looks up the operator's approval for those exact bytes and that deployment. A manifest supplies a `Request` only. Use a fresh activation per worker. The following example models a reviewed read-only document plugin.

```rust
use streaming_security::{Access, Binding, Level, Operation, Policy, Request};

let read = Operation { interface: "example.document".into(), major: 1, operation: "read".into() };
let write = Operation { operation: "write".into(), ..read.clone() };
let mut policy = Policy::default();
policy.register(read.clone(), Access::Ordinary)?;
policy.register(write.clone(), Access::Admin)?;

let request = Request {
    level: Level::User,
    required: vec![read.clone()],
    optional: vec![write.clone()],
};
let binding = Binding { owner: "example.preview".into(), scope: "document-1".into(), revision: 1 };
let approved = vec![read.clone()]; // From the host's approval store
let grant = policy.activate(binding, &request, approved)?;
assert!(grant.dispatch("document-1", &write, |_| panic!()).is_err());
assert_eq!(grant.dispatch("document-1", &read, |_| 42)?, 42);
grant.revoke();
assert!(grant.dispatch("document-1", &read, |_| panic!()).is_err());
# Ok::<(), Box<dyn std::error::Error>>(())
```

Register exact interface, major version and operation triples. `available` lists reviewable operations. Activation rejects missing required operations and approvals outside the reviewable set. Higher privilege still requires an explicit grant. Hooks, topic reads and publications have separate `Operation` constructors.

Bind each handler to the actual host-selected resource. Check the target again when acting on queued work or callbacks. Use a `Lease` to check liveness beside a previously authorized plan or buffer. Revocation stops future use through the mediator. It cannot undo a completed action or retrieve data already handed out. An optional `Policy::audit` sink receives decision metadata without arguments or results. Keep it nonblocking and treat identifiers as private.

## Carry the caller through nested operations

Start a `CallChain` only at authenticated ingress. Use `Principal::reviewed` for an activated worker or `Principal::configured` for an ordinary host-bound caller. For each approved incoming method use `enter` with the **receiving** principal, including layers. Keep the returned `Call` until reply, timeout or cancellation. Check the current target's scope, exact operation and effective floor with `call.chain().check(...)` before the effect. The original caller and every intermediate principal must hold a privileged operation. A provider can still use its own ordinary dependencies.

Only a trusted host may select a delegation. Match the origin, entry method, receiving activation and concrete resource first. `Call::delegate` then authorizes that one effect on the direct receiver for this invocation. The receiver still needs approval. The exception expires on return and cannot cross another hop or authorize a peer edit. Use `SettingsTarget::access` for the live field floor. Include each possible source of a transformed input with `contributed` before using the result. Every link counts toward the 32-participant limit. A chain check sends the path and delegation flag to `Policy::audit`.

For a private outbound broker, create one `CallSlot` per serialized receiver. Use that slot's principal when entering the receiver. Bind a fresh unpredictable key with `slot.bind(key, call)` and hold the exchange while serving. The broker uses `slot.resolve(key)` after reading a request. Reject missing or stale keys. Pass the resolved chain to queued work and check again at use. Dropping the exchange invalidates pending work even if another caller arrives. See the [delegation tests](tests/delegation.rs).

For SDK worker transport, set `resources.scoped_calls` on the optional sandbox, require the scoped provider or layer handshake and use `exchange_scoped` with a fresh `worker::CallId`. Resolve `CallId::current()` inside your broker's `Services` implementation. The ID only correlates channels. Never use a caller name from a payload or allow a missing context to start a new privileged call.

## Defer a single operation

Deferral is optional. An ordinary call ID or synchronous delegation expires when its exchange closes. To allow one later operation, implement `Services::defer` and `Services::run_deferred` on the host's scoped private broker. Both default to denial.

1. Bind each reviewed identity with `Principal::reviewed_with_refresh` if the host has durable approvals. The callback checks the original activation and revision. A replacement approval must never refresh a retired instance.
2. During the direct handler, match the verified origin, entry, receiving activation, exact effect and resource against a separate operator rule. Validate the payload and call `chain.defer(scope, &effect, expires, payload)`. Keep the result in a bounded `DeferredQueue` on this connection with a fresh, unpredictable `DeferredId`. Return only the receipt. The SDK checks the original entry grant, the receiver's Admin authority and its exact effect grant. Peer edits, worker channels and further delegation are excluded.
3. Use `exchange.complete()` or `call.complete()` only for a fulfilled response before timeout. Drop the guard on every other path. Both paths invalidate ordinary call IDs. Only success allows the queued operation to proceed within the separately approved lifetime.
4. On an execution request, check the connection, take the job once, and release the queue lock. Check the method, pinned target and current policy in `Deferred::run`. Its dispatch callback receives the original arguments and a fresh chain restricted to the saved effect. Keep using the normal broker and check `chain.refresh()` after any further wait before mutation. The chain expires when dispatch returns.

The receipt goes through the same private connection, even when a different thread requests execution. A pending job returns `Busy`. After removal, a failed dispatch consumes the receipt. Drop the queue on disconnect. See the [deferred call tests](tests/deferred.rs).

## Callbacks and peer edits

For trusted in-process registrations, select entry points with `callbacks::Callbacks::new`. Keep a clone for revocation. Check `permits` before calling a factory or accepting a queued reply. Wrap a session listener with `session` to check again on its thread. Use `append` for each factory's separate hook group. The resulting handlers check a lease at each invocation without database access or broker traffic. A withdrawn handler passes through to the next handler. Cleanup still runs. For client routes, apply `client::permits_action` to the original target and the returned action before acting on the result. Check resource, connection and payload constraints separately.

For [peer settings](../src/settings/peer.rs), reserve `streaming.settings.set.<key>` on the provider's interface. Bind it to the live owner's declared schema and store. Call `Caller::permits_edit` with the target identity, minimum level and current `PeerEdits` before releasing a revision and again at the write. Require an exact field grant, validate the value against the pinned field and commit only at the supplied revision. An opt-out blocks every peer, including an Admin. Keep operator editing separate. Custom methods still need their own grants and host-defined privilege levels. Split ordinary and privileged effects into separate methods or check the decoded effect in a trusted adapter.

## Isolate a worker

`Sandbox::new(owner, verified_bytes).spawn_piped()` supplies private stdio and diagnostics with no service or device grants. To combine the crates, use `Sandbox::supervised(owner, verified_bytes, grant.clone())` and attach the selected endpoints in `resources` before spawning. Keep the returned process alive and verify the worker's protocol response. Calling `grant.revoke()` closes authorization and triggers process retirement. A host with its own approval store can implement `Supervision` for periodic checks.

- Linux needs Python 3 with ctypes, Bubblewrap with `--seccomp`, libseccomp.so.2 and working user namespaces. The [process filter](../sandbox/src/process_filter.py) denies child process creation and permits threads. A missing filter prevents worker startup. A root host must provide a non-root worker account. Windows uses AppContainer under the current identity and supports private pipes. Both platforms support [named peers](#grant-named-network-access). Worker device grants are Linux-only.
- A grant does not create a device or peer. The host supplies a scoped broker or the exact approved device. Direct render-node access exposes the driver's API to that worker. Keep capture ownership in the host and share only authorized frames when the worker needs no device.
- The default launcher has no full-trust fallback. The `native` feature exposes a separate full-trust entry point. The `legacy` feature supports older Linux packages with host-configured endpoints. Neither is needed for new integrations. Code loaded in the host process shares its privileges.

Run the [independent host example](../sandbox/tests/independent_host.rs) from the SDK root with `cargo test --locked --manifest-path host/Cargo.toml -p streaming-sandbox --features security --test independent_host`. It checks discovery, private file grants, denied access, a successful call and retirement of a running worker.

## Grant access to named files

Keep the default empty for settings-only workers. For host data, open a [`files::FileSet`](../sandbox/src/files.rs) from trusted `FileGrant` records. Choose a dedicated existing data file for each alias. Each record has a `name`, an absolute `path` and an `access` mode of `read`, `write` or `read_write`. Use files in a directory you control. Exclude executables, scripts, configuration that can launch programs, databases and credentials. Treat any worker output as untrusted.

1. Include `files.scope()` in the deployment identity **before** review. It identifies the paths, modes and opened files. Register the exact worker operations from `files.operations()` in your policy. Require signed requests and operator selections for the corresponding names and directions.
2. Pass the same pinned table to `sandbox.resources.files = Some(files.clone())`. The host keeps the handles. Up to 32 regular files of at most 1 MiB each can be shared. Linux uses `openat2` and the host's `/proc/self/fd`. Windows requires a fixed local drive. Symbolic links, multiple hard links and duplicate targets are rejected.
3. For a serving worker, enable `resources.scoped_calls` and set `files.with_authorizer(...)`. Resolve the current call ID against the host's slot. Check the live chain for the requested operation, using the same table across all participants. The broker checks again after acquiring the file lock and before releasing read data. File writes are in-place and may be partial on I/O failure. Revocation prevents future operations and cannot undo bytes already written.

## Select a GPU independently

For Linux, set `resources.gpu` to a selected DRM render node and approve `streaming.worker` v1 `gpu`. The worker can use ordinary GPU driver functions, including compute where supported. The frame channel and additional codec libraries require `encoder` separately. Leave `EncoderDevice.render_node` empty in this configuration. Existing combined `encoder` grants that name a render node continue to provision that device. Leave both device selectors empty for software-only access.

## Restrict combinations of operations

An embedding host can call `Policy::restrict_combinations` with trusted `Combination` rules. Each rule matches a grant from its `left` list and a grant from its `right` list on the same activation. Use exact operations, a distinct ID, disjoint nonempty lists, and choose `CombinationAction::Deny`, `Confirm` or `Warn`. Show warnings for selected pairs without collecting a confirmation ID. Validate the operator's final selection with `Combination::check`. A denial always wins.

Pass the exact confirmed IDs from the same decision to `activate_confirmed` or `activate_native_confirmed`. An ordinary `activate` supplies no confirmations. Keep the rules with the deployment across updates. Never accept confirmation from a worker. The SDK checks combinations at issuance and keeps the resulting permissions immutable. A native worker still has its host account's OS privileges. [Examples and tests](tests/combinations.rs)

## Select a session

Use `session::Subject` for host-verified client and seat identities. Create a `session::Play` with the negotiated stream at each PLAY, including resume. Intersect `session::Scope::narrow` over the provider and each participating layer before dispatch and before accepting the response. An absent result excludes this attempt. A zero mask excludes gamepad effects only. Reject a gamepad reply that targets any slot outside the mask. Keep the subject out of worker messages. Bind the accepted plan to the original generation and activation leases and retire it at pause or disconnect.

## Grant named network access

For isolated Linux and Windows workers use `sandbox::peers::PeerGrant::operations` from the sandbox crate to validate an operator-owned list and collect the exact operations. Bind the full transport, alias, address and port mapping into the reviewed scope. A name must identify the same endpoint across the call chain. Set `resources.named_network` to a `NamedNetwork` with that list and a broker factory. The sandbox passes only the approved subset to the factory. Leave the older `resources.network` empty.

On Windows the launcher attaches two additional private pipe ends only when the approval selects at least one named peer. The AppContainer retains its zero-capability profile. Internet sockets stay in the host. Windows rejects a preconfigured broad network channel. Supply a retirement callback on `NetworkChannel` that immediately cancels pending socket operations for this worker.

The host broker owns the sockets and audits denied destinations. For serving endpoints enable `resources.scoped_calls`, resolve the call ID when opening the socket, check the exact operation on the chain and retain that chain with the sender. Check its liveness on each use. A new exchange never authorizes an old sender. [Worker usage](../README.md#send-to-a-named-destination)
