# Auditing the public API

Use three checks together. The Rust inventory matches public declarations to
routes, the [native inventory](native-inventory.md) covers the SDK headers,
and the binding suites exercise observable behavior against one library.
The tables use the exact domain and local operation names in the
[generated catalog](catalog.md).

## Check a build

Run from the SDK root with Python 3.11+, Clang, the native dependencies for
the selected features, and the Rust toolchains in the [workflow](../.github/workflows/abi.yml).
Only load a trusted library. These commands assume Cargo's default target directory.

```sh
cargo build --locked --all-features --manifest-path abi/Cargo.toml
python3 -B abi/tools/inventory.py --target-dir target/inventory \
    --library abi/target/debug/libstreaming_abi.so --require-all > linux.json
python3 -B abi/tools/catalog.py --strict --check --inventory linux.json
python3 -B abi/tools/test_catalog.py
python3 -B abi/tools/binding_catalog.py --check
python3 -B abi/tools/check_bindings.py
python3 -B abi/tools/native_inventory.py --check
```

`--require-all` checks every domain and the set of public values reported by
[bridge.constants](constants.md). It also compares each linked contract to
its source TSV byte for byte. For a smaller library use `--verify-library`
to check only the linked contracts. Omit `--library` for a source inventory.
Use `--offline` with a populated Cargo cache. `--reuse` trusts the existing
rustdoc JSON, so only use it for unchanged sources, toolchain, platform and
features. Use `--crate host --crate client` or `--no-modules` for a local
investigation. Use the complete profile for the strict comparison.

## Partial catalogs

Use `--verify-library` with `--catalog-roles` for a library built with only
a subset of the method roles in `abi/contracts/roles`. List every enabled
role, including those selected by other Cargo features. The shared rows are
always included. For example, the following checks the pure host profile.

```sh
cargo build --locked --manifest-path abi/Cargo.toml --no-default-features --features host-api,host-values
python3 -B abi/tools/inventory.py --target-dir target/inventory --offline \
    --library abi/target/debug/libstreaming_abi.so --verify-library --catalog-roles host-protocol-values > reduced.json
```

The inventory compares each linked table byte for byte against the selected
rows in contract order. It records the roles in the report. It does not infer
a role from missing operations. A full `--require-all` run rejects this
option and compares every row and domain. The declarations in both reports
come from the configured crate profiles, including the full runtime.

For a standalone Cargo installation without rustup, `--toolchain PATH`
uses the current Cargo and requires a rustdoc with JSON output support.
On Windows pass `--target x86_64-pc-windows-gnu` for native UCRT64 builds.
Add `--dll-dir DIR` for each trusted dependency directory required to load
the supplied DLL. The directories apply only to library loading in this
process. Release checks use the pinned toolchain.

## Source and target coverage

[Inventory configuration](tools/inventory.py) lists the crates, feature
selections and rustdoc version. The Linux configuration includes host, client,
portable, manager, runtime, transport and module crates. Windows adds the
platform worker. For a cross target supply `--target TRIPLE` and set up its
native headers, SDKs, toolchain and build dependencies. Pass the resulting
files together to check target-specific additions.

```sh
python3 -B abi/tools/catalog.py --strict --check \
    --inventory linux.json --inventory windows.json \
    --inventory macos.json --inventory android.json
```

- Rustdoc includes public `#[doc(hidden)]` items that hosts and providers
  can call, including the trace activity and wire-format helpers. Private
  items and test-only features stay outside the production builds.
- `operations` contains public free functions, inherent methods and trait
  method declarations, including those without bodies. Paths follow rustdoc
  and can name a defining module behind a public re-export. Several generic
  implementations can share one path. The key is the crate directory plus
  the fully qualified path. Keep the source spans when comparing counts.
- `values` contains public constants, associated constants and statics.
  [Value mappings](parity/constants/) distinguish static values from active
  runtime tables and negotiated capabilities.
- [Base mappings](parity/) describe a direct call, adapter, callback, data
  representation or lifecycle step. An `owner` row identifies the related
  endpoint for a Rust operation that stays with the embedding application.
  Its notes describe the boundary. These rows count toward inventory
  coverage and do **not** establish standalone C calls or sandbox support.
  See the [sandbox audit](../docs/sandbox/README.md) for execution paths.
  [Platform additions](parity/targets/)
  account for different target APIs. [Platform types](parity/types/) document
  additional representations separately from callable counts.
- A route may name a domain's `@open`, `@close` or `@share.NAME`, a fixed
  method or an operation with a dynamic suffix. Multiple source declarations
  may use one route. Inspect each mapping's notes and the linked guide for
  its configuration, grants, callback protocol and failure behavior.
- Struct fields, enum variants, macros and trait implementation overrides
  do not add standalone function names. Verify them through the relevant
  serialized types, callbacks, native layouts and tests. Provider-supplied
  exports and one retired C field have [explicit classifications](native-inventory.md#boundaries).

The catalog check rejects gaps, colliding identifiers, unknown routes,
missing target or value metadata and stale generated files. After updating
[contracts](contracts/), run `python3 -B abi/tools/catalog.py` and
`python3 -B abi/tools/binding_catalog.py`. Check the Rust raw declarations
with `sh abi/bindings/rust/generate.sh --check`. Keep the application
wrapper free of dependencies on the Rust implementation.

## Execution evidence

Build and run the [Linux conformance suite](README.md#run-conformance-checks-on-linux).
Every binding must pass the same binary and JSON cases and the
[callback scenarios](tests/peers/README.md). The suite also loads one
portable plugin through each language.

With the worker, loopback and repair scenarios enabled, the
[outcome check](tools/check_outcomes.py) requires each binding to exercise
every contracted method, prefix and `@share.NAME` service. It compares the
ordered results of each suite across the selected languages. The optional
`STREAMING_METHOD_REPORT` TSV counts successful C statuses and asserted
errors for one binding. It combines shared vectors, portable plugin calls,
scripted peer calls and repair cases. It excludes endpoint creation, other
binding-specific tests and standalone HDR checks. A dynamic prefix needs
at least one concrete suffix. The check rejects missing, unknown and
ambiguous operations.

A successful C status can carry a refusal from the host. Some operations
can only return errors on Linux or without a privileged host. For these,
the tests check the refusal and preserve the authority of the host.
Use the [instrumentation guide](tools/coverage/README.md)
to correlate executions with source declarations. The verifier separates
language profiles, checks the library build ID and reports per-export,
domain and function counts.

`entry_counts` measures matched LLVM function entries. `span_hits` records
executed regions beginning inside a declaration's lines and may include a
closure. An entry can come from an internal call. A missing hit may reflect
a trait signature, inlining, a platform condition or an unexercised path.
Inspect the actual behavior and error assertions before claiming equivalence
for a specific operation. Cross-compilation and emulation cannot establish
behavior on physical devices.
