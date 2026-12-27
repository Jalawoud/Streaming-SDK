#!/usr/bin/env bash
# Linux cross-language qualification against one existing shared object.
set -euo pipefail
cd "$(dirname "$0")/.."
lib=$(cd "${STREAMING_ABI_LIB_DIR:-target/debug}" && pwd -P)
export STREAMING_ABI_LIB_DIR=$lib STREAMING_ABI_LIBRARY="$lib/libstreaming_abi.so"
export STREAMING_VECTORS="$PWD/tests/vectors.tsv" LD_LIBRARY_PATH="$lib:${LD_LIBRARY_PATH:-}"
test -r "$STREAMING_ABI_LIBRARY"
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
if (($# == 0)); then set -- c cpp rust jvm python go csharp apple; fi
for binding in "$@"; do
    echo "Checking $binding"
    case "$binding" in
        c)
            for test in tests/abi src/audio/conformance src/reporting/conformance; do
                cc -std=c11 -pedantic -Wall -Wextra -Werror -Iinclude "$test.c" -L"$lib" -lstreaming_abi -o "$scratch/test"
                "$scratch/test"
            done
            ;;
        cpp|jvm)
            flags=()
            if [[ $binding == jvm ]]; then
                flags+=("-DKOTLINC_EXECUTABLE=${KOTLINC_EXECUTABLE:-$(command -v kotlinc)}")
                [[ ${flags[0]} != "-DKOTLINC_EXECUTABLE=" ]]
            fi
            cmake -S "bindings/$binding" -B "$scratch/$binding" -DSTREAMING_ABI_LIBRARY="$STREAMING_ABI_LIBRARY" -DBUILD_TESTING=ON "${flags[@]}"
            cmake --build "$scratch/$binding"
            ctest --test-dir "$scratch/$binding" --output-on-failure --no-tests=error
            ;;
        rust) cargo test --locked --manifest-path bindings/rust/Cargo.toml ;;
        python) (cd bindings/python && python3 -B -m unittest -v test_streaming_sdk) ;;
        go) (cd bindings/go && CGO_ENABLED=1 CGO_LDFLAGS="-L$lib" go test -race -count=1 .) ;;
        csharp) dotnet run --project bindings/csharp/tests/Conformance.csproj ;;
        apple) bindings/apple/test.sh "$lib" ;;
        *) echo "Unknown binding $binding" >&2; exit 2 ;;
    esac
done
