#!/usr/bin/env bash
# Linux cross-language qualification against one existing shared object.
set -euo pipefail
cd "$(dirname "$0")/.."
lib=$(cd "${STREAMING_ABI_LIB_DIR:-target/debug}" && pwd -P)
export STREAMING_ABI_LIB_DIR=$lib STREAMING_ABI_LIBRARY="$lib/libstreaming_abi.so"
export STREAMING_VECTORS="${STREAMING_VECTORS:-$PWD/tests/vectors.tsv}" LD_LIBRARY_PATH="$lib:${LD_LIBRARY_PATH:-}"
test -r "$STREAMING_ABI_LIBRARY"
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
if (($# == 0)); then set -- c cpp rust jvm python go csharp apple; fi
# The complete suite must exercise every catalog operation in each language.
# Only aggregate reports written by this invocation.
unset STREAMING_METHOD_REPORT_DIR
if [[ ${STREAMING_WORKER_SCENARIO:-0} == 1 && ${STREAMING_LOOPBACK_SCENARIO:-0} == 1 &&
      ${STREAMING_REPAIR_SCENARIO:-0} == 1 ]]; then
    mkdir "$scratch/reports"
    STREAMING_METHOD_REPORT_DIR=$(cd "$scratch/reports" && pwd -P)
    export STREAMING_METHOD_REPORT_DIR
elif [[ -n ${STREAMING_METHOD_TRANSCRIPTS:-} ]]; then
    echo "Enable the worker, loopback and repair scenarios to save method transcripts." >&2
    exit 2
fi
for binding in "$@"; do
    echo "Checking $binding"
    if [[ -n ${STREAMING_PROFILE_DIR:-} && $binding != jvm && $binding != apple ]]; then
        source tools/coverage/profile.sh "$binding" suite
    fi
    case "$binding" in
        c)
            for test in tests/abi tests/resources tests/retirement tests/present tests/application src/{audio,reporting,hooks,portable,sound}/conformance src/{desktop,encoder}/lease_test; do
                cc -std=c11 -pthread -pedantic -Wall -Wextra -Werror -Iinclude "$test.c" -L"$lib" -lstreaming_abi -o "$scratch/test"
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
            tests=(ctest --test-dir "$scratch/$binding" --output-on-failure --no-tests=error)
            if [[ -n ${STREAMING_PROFILE_DIR:-} && $binding == jvm ]]; then
                for language in java kotlin; do
                    source tools/coverage/profile.sh "$language" suite
                    "${tests[@]}" -R "^${language}_"
                done
            else
                "${tests[@]}"
            fi
            ;;
        rust)
            # Cargo prepends its target/debug to the loader path during test.
            # Never let a previous SDK build shadow the selected library.
            cargo test --locked --manifest-path bindings/rust/Cargo.toml --target-dir "$scratch/rust"
            ;;
        python) (cd bindings/python && python3 -B -m unittest -v test_streaming_sdk) ;;
        go) (cd bindings/go && CGO_ENABLED=1 CGO_LDFLAGS="-L$lib" go test -race -count=1 .) ;;
        csharp) dotnet run --project bindings/csharp/tests/Conformance.csproj ;;
        apple) bindings/apple/test.sh "$lib" ;;
        *) echo "Unknown binding $binding" >&2; exit 2 ;;
    esac
done

# All consumers use the very same standalone plugin and SDK binary.
tests/portable/check.sh "$@"
tests/peers/check.sh "$@"
tests/hdr/run.sh "$@"
if [[ -n ${STREAMING_METHOD_REPORT_DIR:-} ]]; then
    summary=()
    if [[ -n ${STREAMING_METHOD_REPORT:-} ]]; then
        summary=(--output "$STREAMING_METHOD_REPORT")
    fi
    python3 -B tools/check_outcomes.py "$STREAMING_METHOD_REPORT_DIR" "$STREAMING_VECTORS" "$@" "${summary[@]}"
fi
# Cross-language calls in a single process, including on foreign threads.
groups=" $* "
if [[ $groups == *" cpp "* && $groups == *" rust "* && $groups == *" python "* ]]; then
    if [[ -n ${STREAMING_PROFILE_DIR:-} ]]; then
        source tools/coverage/profile.sh mixed logs
    fi
    tests/logs/check.sh
fi

# Retain only normalized method, prefix and status records. Leave all test
# profiles, inputs and provider bytes inside the disposable directory.
if [[ -n ${STREAMING_METHOD_TRANSCRIPTS:-} ]]; then
    mkdir -- "$STREAMING_METHOD_TRANSCRIPTS"
    cp -- "$STREAMING_METHOD_REPORT_DIR"/*.{portable,peers,repair}.tsv "$STREAMING_METHOD_TRANSCRIPTS/"
fi
