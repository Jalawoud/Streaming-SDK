# Auditing the public API

Run from the SDK root with Python 3.11+, the toolchain specified in
[tools/inventory.py](tools/inventory.py), the native build dependencies of
the crates in scope and a trusted SDK build.

```sh
python3 -B abi/tools/inventory.py --target-dir target/inventory \
    --library /absolute/path/to/libstreaming_abi.so > inventory.json
```

Omit `--library` for a source-only inventory. Add `--offline` with a
populated Cargo cache. For a smaller check use e.g. `--crate host --crate
client`. Use `--reuse` only with unchanged sources, toolchain, target and
features. It skips compilation and trusts the existing rustdoc JSON.

The tool gets public functions, inherent methods and trait methods from
rustdoc. It counts declarations, including distinct generic implementations
at different source locations, and records their defining paths. Paths can
contain private module names even when the item has a public re-export.
Signatures without bodies require separate evidence from implementations.
Review the selected feature flags and platform in `crates`.

`review` groups declarations by likely owner. With a library, the Python
binding calls the C API to list domains. `missing_review_domains` flags
queues whose names are absent from the loaded build. A domain can expose a
subset, combine several Rust methods or route through another domain. Check
the operation, request, response, grants, lifetime and failure paths against
the original API. No domain list establishes parity.

## Linux baseline

With nightly-2026-08-20 and this script's 12 crate configurations, the initial
Linux x86-64 scan counted 1,308 declarations (1,029 inherent methods, 164
free functions and 115 trait methods). Four groups worth checking separately
when auditing domain coverage are listed below.

| Review area | Declarations | Examples |
| --- | ---: | --- |
| Streaming compatibility (`transport`) | 23 | Controller reports, FEC, stream offers, video receivers |
| Network reporting (`reporting`) | 8 | Reason classification and audit reporting |
| Host drivers (`reporting`) | 3 | Dependency validation |
| Host hooks (`hooks`) | 17 | Stack ordering, continuations and guards |

These counts are an initial review list. Some behavior may already be reached
indirectly. The inventory excludes constants, fields, macros, trait impl
overrides, standalone module crates and C-only headers. Other targets and
feature combinations require separate builds. Check the original portable,
host manager and client headers for native-only operations.

## Execution evidence by binding

To compare individual consumers, build the ABI with Rust coverage
instrumentation (`RUSTFLAGS="-C instrument-coverage"`) and matching
`llvm-tools`. Run each binding's conformance suite against that same library,
with a distinct empty profile directory for each language. For example, set
`LLVM_PROFILE_FILE="$PWD/profiles/rust/%p-%m.profraw"` for the Rust process.
Use the Rust toolchain's matching LLVM binaries to convert each set.

```sh
llvm-profdata merge -sparse profiles/rust/*.profraw -o rust.profdata
llvm-cov export -instr-profile=rust.profdata /absolute/path/to/libstreaming_abi.so > rust.json
python3 -B abi/tools/inventory.py --target-dir target/inventory --reuse \
    --coverage rust=rust.json > evidence.json
```

Repeat `--coverage NAME=FILE` in the same invocation for C, C++, Swift,
Objective-C, Java, Kotlin, Python, Go and C# as applicable. Keep their
profiles separate, including JVM languages. A missing report means there
is no execution evidence for that language in this run. Import rejects
reports with no executed code in `abi/src`. Use the same checkout and source
revision for profiling and inventory.

`span_hits` identifies language reports with an executed code region starting
inside the declaration's source lines. A hit can result from an internal call,
shared line or nested closure. A missing hit can reflect inlining, conditional
compilation, an untested branch or a missing adapter. Validate actual
observable results through each binding before marking an operation complete.
