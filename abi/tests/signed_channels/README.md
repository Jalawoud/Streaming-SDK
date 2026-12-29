# Verify signed worker channels

Run from the SDK root on Linux with Bubblewrap or on Windows with AppContainer.
Use a native Rust toolchain and Python 3. The builder links the embedded ABI to
the [test worker](worker.rs) using the locked dependencies. On a fresh checkout
populate the Cargo cache first.

```sh
cargo fetch --locked --manifest-path abi/Cargo.toml
cargo fetch --locked --manifest-path abi/bindings/rust/Cargo.toml
```

On Linux run these checks from a regular user account.

```sh
python3 -B abi/tests/signed_channels.py --target-dir host/target
export STREAMING_TEST_HOST_WORKERS="$PWD/host/target/debug/examples"
cargo test --locked --manifest-path host-plugins/Cargo.toml --test signed_channels -- --ignored --nocapture
cargo test --locked --manifest-path host-plugins/Cargo.toml --features protected-state --lib protected::worker_test::signed_protected -- --exact --ignored --nocapture
```

On Windows use PowerShell.

```powershell
python -B abi/tests/signed_channels.py --target-dir host/target
$env:STREAMING_TEST_HOST_WORKERS = (Resolve-Path host/target/debug/examples).Path
cargo test --locked --manifest-path host-plugins/Cargo.toml --test signed_channels -- --ignored --nocapture
```

The [host](../../../host-plugins/tests/signed_channels.rs) signs each role and
approves its exact deployment. Loopback TCP and UDP servers sign fresh challenges
with a temporary key. The worker verifies their replies through the SDK broker.
The host checks the denial receipts against its audit records and verifies that
unapproved peers remain idle. A provider can reach its approved peers during a
call only when its caller also holds the grants.

Windows rejects protected worker deployments. The Linux
[protected-state check](../../../host-plugins/src/protected/worker_test.rs)
uses a signed Admin worker with a local operator decision and an in-memory
vault. It checks stale writes, owner separation and revocation. It does not
contact a machine credential service or qualify its installation.
