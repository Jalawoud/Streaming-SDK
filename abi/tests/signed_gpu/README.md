# Signed provider with an optional GPU

The [provider](worker.rs) echoes its input when the optional GPU grant is
withheld. The [host test](../../../host-plugins/tests/signed_gpu.rs) signs
the executable, uses a temporary approval store and checks that the provider
stops accepting requests after revocation. The Windows test also rejects
a raw device deployment before creating an approval.

Build from the SDK root after fetching the locked ABI, Rust binding and
host plugin dependencies. Linux requires Bubblewrap, a C compiler,
pkg-config and the libdrm development headers. No device is needed for
the first check.

```sh
python3 -B abi/tests/signed_gpu.py --target-dir host/target
export STREAMING_TEST_HOST_WORKERS="$PWD/host/target/debug/examples"
cargo test --locked --manifest-path host-plugins/Cargo.toml --test signed_gpu -- --ignored --exact signed_gpu_no_device --nocapture
```

On Windows use the native toolchain and set the environment variable
in PowerShell with `$env:STREAMING_TEST_HOST_WORKERS = "$PWD\host\target\debug\examples"`.

For the optional hardware check select an Intel i915 render node you
intend to test and set `STREAMING_TEST_I915_NODE` to its absolute
`/dev/dri/renderD…` path in the same shell. The test fails on a missing
or mismatched selection. It needs ordinary access to that node.

```sh
cargo test --locked --manifest-path host-plugins/Cargo.toml --test signed_gpu -- --ignored --exact signed_gpu_selected_node --nocapture
```

The trusted reference and signed worker use the same executable. Each
creates a fresh 4 KiB i915 GEM object, writes a seeded pattern, unmaps
and remaps it, verifies every word and closes the object. The worker
checks that the approved node is the only entry under `/dev/dri`.
A second resource selection must remain pending. Revocation must stop
both live calls and new activations. This exercises real device access
and CPU mapping of private device buffers. It makes no shader, encoder
or GPU timing claim.
