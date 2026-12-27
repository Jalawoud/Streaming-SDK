#!/usr/bin/env bash
# Linux. Load Rust and C++ workers into a Python host using one C runtime.
set -euo pipefail
suite=$(cd "$(dirname "$0")" && pwd -P)
abi=$(cd "$suite/../.." && pwd -P)
lib=$(cd "$abi" && cd "${STREAMING_ABI_LIB_DIR:-target/debug}" && pwd -P)
export STREAMING_ABI_LIB_DIR="$lib" STREAMING_ABI_LIBRARY="$lib/libstreaming_abi.so"
export LD_LIBRARY_PATH="$lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
test -r "$STREAMING_ABI_LIBRARY"

scratch=$(mktemp -d "${TMPDIR:-/tmp}/streaming-logs.XXXXXXXX")
scratch=$(cd "$scratch" && pwd -P)
trap 'rm -rf -- "$scratch"' EXIT
cd "$scratch"
cargo build --locked --manifest-path "$suite/Cargo.toml" --target-dir "$scratch/rust"
c++ -std=c++17 -pthread -Wall -Wextra -Werror -pedantic -fPIC -shared \
    -I"$abi/include" -I"$abi/bindings/cpp" "$suite/worker.cpp" \
    -L"$lib" -lstreaming_abi -o cpp.so
PYTHONPATH="$abi/bindings/python" python3 -B "$suite/test_factory.py" -v
