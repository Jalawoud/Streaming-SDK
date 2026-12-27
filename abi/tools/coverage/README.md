# Linux binding execution evidence

Run from an unchanged SDK checkout with the [binding toolchains](../check-bindings.sh),
GNUstep, Python 3.11+, GNU binutils and `llvm-profdata`, `llvm-cov` and
`llvm-cxxfilt` matching the LLVM version in `rustc -vV`. Use a fresh Cargo target.
Keep the profiling wrapper scoped to the SDK build so the test executables
do not add their own counters.

```sh
out=$(mktemp -d)
python3 -B abi/tools/inventory.py --modules --target-dir "$out/docs" > "$out/declarations.json"
RUSTC_WRAPPER="$PWD/abi/tools/coverage/rustc-wrapper" \
    cargo build --locked --all-features --lib --manifest-path abi/Cargo.toml --target-dir "$out/build"
abi/tools/coverage/run.sh "$out/build/debug/libstreaming_abi.so" "$out/docs" "$out/evidence"
```

The last command accepts an existing trusted, instrumented library with an ELF
build ID and matching [rustdoc cache](../../inventory.md). It runs all bindings
against that library and requires each language to dispatch every catalog domain.
It uses Go's race runtime to flush native counters at exit. The combined logging
test has a separate profile and contributes to no individual language's totals.

The `report` directory contains `summary.tsv`, `stages.tsv`, `domains.tsv`,
`exports.tsv` and `inventory.json`.
The verifier checks every profile's build ID and compares positive function
counts from both LLVM tools. `entry_counts` sums matching instantiations by
language, using the full demangled path, source file and first code region.
Unmangled C exports use their C name. For local macros, `entry_line` can identify
the definition while rustdoc identifies the invocation. An empty map means
no positive match. Check `has_body` and `llvm_records` before interpreting it.

A function may run internally. For example, `streaming_open_v1` delegates to
`streaming_open_shared_v1`. One domain dispatch can reach several endpoints.
Counts establish execution only. Use the conformance assertions to assess
specific results, error behavior and lifetimes. See [inventory](../../inventory.md)
for the separate limitations of `span_hits`.
