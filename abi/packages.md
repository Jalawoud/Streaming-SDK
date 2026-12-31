# Signed packages and live host graphs

The `packages` domain requires `host-managers`, enabled by the default `managers` feature. It is a **trusted host administration API**. The host controls the entire configuration, files, method selection, caller identities and operation grants. Never forward requests directly from a guest or web route. The endpoint owns a database, a verified module, one update selection and optionally a live graph. Closing it releases those objects. Methods take JSON unless marked binary. Send empty bytes for no input. A successful mutation returns JSON null unless otherwise indicated.

## Configure

Every top-level field is optional. Use `{}` for an in-memory catalog. Provide absolute trusted paths, including an absolute `database` for persistent changes.

```json
{
  "database": "/private/app/plugins.db",
  "files": {
    "id": "example",
    "pinned_key": "/trusted/example.pem",
    "executable": "/trusted/example.worker",
    "signature": "/trusted/example.sig"
  },
  "configured": {
    "directory": "/trusted",
    "package": {
      "id": "example",
      "pinned_key": "example.pem",
      "signature": "example.sig",
      "executable": "example.worker"
    }
  },
  "bundle": {"config": "/trusted/bundle.json"},
  "session": {
    "path": "/trusted/session.json",
    "caller": "hostapp",
    "grants": [{"interface":"example.math","major":1,"operation":"inc"}],
    "builtins": [{
      "name":"demo",
      "descriptor":{"id":"example.math","major":1,"minor":0,"operations":["inc"]}
    }]
  }
}
```

`configured` and `session` are supported on Linux and Windows. A configured package can include `drivers` and `updates` as in the [host package schema](../host-plugins/src/module/configured.rs). The optional bundle `id` selects a distribution identity. Omit it to use the SDK default. Set `local_operator` only on a dedicated local administration handle after verifying the operator independently. This flag enables local-only commands, it cannot authenticate a caller or elevate the process.

The `database` capability can be shared between trusted host handles, including managers and built-in state. This is a full connection reference. Keep it private to the host. It retains the connection after the source closes, without carrying local operator access, verified worker selection, or the original path. Omit the database path at open when importing one. Delayed open and path-based one-shot launch are unavailable on an imported connection.

A local operator can explicitly share `protected_core` on Linux, macOS and Windows. On Windows, `protected_builtin` uses the pinned `builtin.id`. These are separate capabilities from `database`. The SDK opens the platform-protected backend for the selected namespace. Give one capability only to the matching trusted [state](state.md) endpoint with `{"channel":"protected","local_operator":true}`. Never pass these handles or any administrative handle to a worker.

## Worker operations

* Only `files.executable` is required to read or package an artifact. `module.package_files` takes a manifest path, preserves the original input bytes for the SDK parser, and returns unsigned binary package bytes. JSON null selects the default version 3 manifest with no drivers. Signing requires the ID, in-memory verification additionally requires the pinned key, and full file checks also require the signature path.

* `module.package` receives one compact JSON manifest, a newline and raw executable bytes. It returns unsigned binary package bytes. `module.signing_message` takes raw package bytes and returns the exact binary message to sign offline for the pinned `files.id`.
* `module.read_artifact` reads raw bytes at the configured executable path. `module.inspect_files` verifies the file set and returns the manifest, owner, digest and approval requirement without selecting a worker.
* `module.verify_files` selects the verified file set. `module.verify` instead accepts a raw 64-byte signature followed by package bytes, using the same pinned ID and public key. `module.configured` uses the deployment's managed selection and fallback policy. All three invalidate the previous selection before verification and return the same JSON as `module.metadata`, containing `artifact` and `privileges`.
* `module.drivers` merges an array of host-approved driver declarations into the selection. Invalid declarations clear it. On Linux and Windows, `module.prepare_launch` records declarations and returns a readiness boolean. `module.review` takes a boolean for the protected deployment and returns the standalone review or null. `module.run` uses the SDK's supervised, unprotected private-state launch and blocks until exit. Verification by itself never grants a requested operation.

* On Linux and Windows, `module.session_scope` applies the [session selector](../host-plugins/src/interfaces/extensions/plans.rs) to a verified signed User provider. Each change requires approval. Invalid selectors clear the selection.
* On Linux, local-only `module.run_protected` uses the protected-state service. Local-only `protected.serve_core` takes the numeric client UID and `protected.serve_module` takes `{"uid":1000,"id":"example","pinned_key":"/trusted/example.pem"}`. These calls block while serving. The SDK retains its native operator and identity checks.
* `assigned.review` accepts a trusted [assignment file](../host-plugins/assigned.md) path. Only the host can attach a worker to a resource.
* `encoder.review` on Linux and Windows takes a signed playback encoder configuration path and returns its review. `display.active_targets` on Windows returns active display targets.

## Administration

* Local-only `file.read` accepts `{"path":"/private/decision.json","limit":65536}` and reads regular files with a positive limit up to 128 MiB. Pass those bytes directly to `permissions.validate` for strict parsing. This does not authorize or apply the decision.
* For verification before database creation, open a local operator handle with no database path. Use only `file.read`, `permissions.validate`, `module.inspect_files`, `module.verify`, `module.verify_files` or `module.metadata` before calling `database.open` once with an absolute JSON path string. This retains the verified selection. Live state and graphs cannot be rebound.

* `permissions.list` lists reviews. `permissions.decide` accepts the [SDK decision](../host-plugins/src/permissions.rs) for an authenticated console action, including owner, artifact, scope, revision, action and any selected optional operations and combination confirmations. Local-only `permissions.decide_local` uses the local decision path. Linux and Windows `permissions.approve_root` additionally requires the native elevated operator check. Keep the resulting launch pin private to the local startup configuration.
* `permissions.decide` reports a stale or missing review as FAILED with
  `module state: Conflict`. The state errors `module state: InvalidValue`
  and `module state: InvalidKey` also use FAILED. Malformed decisions
  return INVALID. Keep all other diagnostics private to the host.
* `database.driver_dependencies` lists claims. `database.record_driver_dependencies` replaces the verified module's catalog entries with the supplied declaration array. Local-only `database.prepare_secret_migration` prepares the journal for migration. Local-only `database.remove_module_data` requires the exact verified artifact digest as a JSON string and permanently deletes that owner's state, settings and driver records. Use the [state API](state.md) for normal state operations.
* `log_level` parses a level name or number. `log_directory` returns the path corresponding to the database, or null in memory.

## Built-in database transactions

Supply host-owned lower-case table names and named statements at open. Reserve each declaration for its owning built-in. For example, add this configuration to the handle.

```json
{
  "builtin": {
    "id": "demo",
    "tables": ["metrics"],
    "statements": {
      "create": "CREATE TABLE IF NOT EXISTS metrics (id INTEGER PRIMARY KEY, value BLOB)",
      "insert": "INSERT INTO metrics VALUES (?1, ?2)",
      "all": "SELECT id, value FROM metrics ORDER BY id"
    }
  }
}
```

Call `database.initialize_builtin` to run SQL and record steps atomically.

```json
{"steps":[
  {"op":"sql","name":"create"},
  {"op":"sql","name":"insert","params":[1,[255,0]]},
  {"op":"put","key":"version","value":[1]},
  {"op":"get","key":"version"}
]}
```

The reply array contains one result per step. SQL returns row arrays or `{"changes":1}` when no columns are returned. Parameters and cells support null, text, signed 64-bit integers, finite reals and byte arrays. Record reads return bytes or null. Record writes return null. `database.read_builtin` uses the same format for read-only SQL steps in a single snapshot. Statements are predeclared individually. Access to module records, worker tables, transaction control, pragmas, attached databases, triggers and unapproved functions is denied.

With `"callback":true`, the peer receives the same method name and initial result array. During this callback only, use `streaming_service_v1` with `database.step` and one step object. Return a JSON reply for the caller. Any failed step, failed callback or invalid reply aborts the transaction. Do not call another handle using the same database from inside the callback. The SDK holds the connection lock for the entire transaction.

Successful initialization retains a store. `database.store.get` takes a key, `database.store.list` takes a prefix and returns keys, and `database.store.apply` accepts [state](state.md) checks and changes.

## Updates

1. `update.bundle` or `update.configured` selects an update source and clears any prior release. The result includes id, settings ID, repository, target and image byte limit. A worker with no update source returns null. On Linux set `encoder_config` to an operator-pinned encoder registration file instead of `configured` for update discovery. This does not enable standalone launch.
2. `update.verified_version` and `update.installed_bundle` report the current version and verified distribution path. `update.verify_release` receives signed release document bytes. `update.downloaded` instead reads the staged release or returns null. Both clear the previous release first and return a version, filename and verified release. `update.newer` compares this selection with the installed version.
3. `update.stage` receives the raw image. The SDK checks the bytes and stages the release. `update.review_download` records any approval requirements in the database. `update.install` always applies the database policy. After successful installation, verify the intended module again before starting it.

## Session graph

* `session.packages`, `session.release_lock` and `session.review` read the pinned graph and report package summaries, source pins or operator reviews. `session.load` loads a long-lived graph with no one-shot consumers. `session.close` drops it. `session.run` uses a separate one-shot configuration with a persistent database and no built-ins.
* For local operator startup only, `session.startup_args` accepts the host's original pairs of `--trust-root-plugin` and pin strings. Never populate this from a package or remote request. The default trusts no native Root providers.
* `session.provider_owner` takes `[interface,major]`. `session.service.*` routes the [interfaces client operations](interfaces.md) with the bound caller and grants, e.g. `session.service.call_reported`. Each configured host built-in receives `NAME.provider.call` using that same provider completion format and can declare its own `grants`. The graph only selects pre-registered names. The callback executes on a provider thread.
* A built-in with `"init":true` receives `NAME.worker.run` with the descriptor on its provider thread. Return JSON null on success. During initialization the [worker services](state.md) support diagnostics, cancellation, resource claims, deferred cleanup and helpers. Callback methods use the same `NAME.` prefix.
* Inside a built-in `NAME.provider.call` callback, use `streaming_service_v1` with an interfaces operation such as `call_reported` under the provider’s own grants. These services expire on return. `session.register` takes `[interface,major]` and registers the selected verified worker on the live graph.
* `session.run_consumer` runs the verified module with its own `session.consumer_grants`, empty by default. `session.audit` exposes up to 256 recent network decisions. A shared `network` capability gives the live graph the originating decision authority and audit history, without importing plugin grants. Otherwise the audit is local to the endpoint.

Malformed calls and invalid handle state return INVALID. SDK failures return FAILED. A deployment that needs approval can report `permission_required`. Unsupported operations and disabled local-only methods return UNSUPPORTED. Treat diagnostics as private host output. Service operations retain the SDK result and decision envelopes. A failed package operation does not itself end a stream.
