# Verify signed settings, private state and files

Use the SDK root on Linux with Bubblewrap or Windows with AppContainer. These
checks create a temporary approval database and disposable files. They require
a native Rust toolchain and Python 3. The embedded ABI builder uses the Cargo
cache in offline mode after the fetch steps below.

```sh
cargo fetch --locked --manifest-path abi/Cargo.toml
cargo fetch --locked --manifest-path abi/bindings/rust/Cargo.toml
cargo build --locked --manifest-path host/Cargo.toml --target-dir host/target --features worker --example signed_settings_worker
python3 -B abi/tests/signed_storage.py --target-dir host/target
```

Run the [same assertions](../../../host-plugins/tests/signed_settings.rs) once
with the [Rust example](../../../host/examples/signed_settings_worker.rs)
and again with the [embedded C ABI worker](worker.rs). The second pass also
runs the [file test](../../../host-plugins/tests/signed_files.rs).

```sh
export STREAMING_TEST_HOST_WORKERS="$PWD/host/target/debug/examples"
cargo test --locked --manifest-path host-plugins/Cargo.toml --test signed_settings -- --ignored --nocapture
export STREAMING_TEST_HOST_WORKERS="$PWD/host/target/debug/abi-settings"
cargo test --locked --manifest-path host-plugins/Cargo.toml --test signed_settings --test signed_files -- --ignored --nocapture
```

On Windows replace `python3` with `python` if necessary. In PowerShell use
`$env:STREAMING_TEST_HOST_WORKERS = (Resolve-Path host/target/debug/examples).Path`
for the first run and the corresponding `abi-settings` directory for the second.

## What to verify

* Distinct signed owners can use identical private keys in their own stores.
  A rejected transaction leaves both records intact. Restarting the provider
  increments a private counter and recovers the operator's saved value.
* A host offers one optional `streaming.settings.set.level` grant. The editor
  can check the revision and propose a single valid field after approval.
  Stale proposals conflict and a different field stays private. After a
  restart the owner must declare its current editing policy again.
* The [file worker](files.rs) can read only `input` and write only `output`
  with separate approvals. Check the independent host observation of the
  reversed 24-byte challenge, read-only and write-only runs, revocation,
  stale approvals and reapproval when the host selects another output.

The embedded worker exercises the C ABI through the Rust binding. Its
[callback relay](relay.rs) forwards successful operations to the authenticated
private worker channel. The host alone selects storage and file paths.
