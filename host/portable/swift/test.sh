#!/usr/bin/env bash
# Run both SwiftPM roles and let the independent C host load the Swift plugin.
set -euo pipefail

cd "$(dirname "$0")"
work=${1:-.build/check}
mkdir -p "$work/lib"
work=$(cd "$work" && pwd)
case "$(uname -s)" in
    # Build a single shared framework on Apple platforms. Linking a second
    # copy of the Swift classes into a plugin would register them twice.
    Darwin) export TMPDIR="$work"; exec ../apple/test.sh ;;
    Linux)  ;;
    *) echo "Use a Linux or macOS Swift toolchain." >&2; exit 1 ;;
esac

cargo build --manifest-path ../Cargo.toml --target-dir "$work/runtime" --release --locked --offline
# Select only the static archive. Neither consumer needs a configured runtime library path.
archive="$work/runtime/release/libstreaming_portable.a"
ln -sf "$archive" "$work/lib/libstreaming_portable.a"
swift_flags=(--scratch-path "$work/swiftpm" -c release -Xlinker "-L$work/lib")
swift build "${swift_flags[@]}" --product SwiftController
bin=$(swift build "${swift_flags[@]}" --show-bin-path)
export STREAMING_TEST_SWIFT_PLUGIN="$bin/libSwiftController.so"

cc=${CC:-cc}
if [[ -z "${STREAMING_TEST_C_PLUGIN:-}" ]]; then
    export STREAMING_TEST_C_PLUGIN="$work/session_plugin.so"
    "$cc" -std=c11 -fPIC -shared -I../include ../tests/session_plugin.c -o "$STREAMING_TEST_C_PLUGIN"
fi
if [[ -z "${STREAMING_TEST_MEDIA_PLUGIN:-}" ]]; then
    export STREAMING_TEST_MEDIA_PLUGIN="$work/media_plugin.so"
    "$cc" -std=c11 -fPIC -shared -I../include ../tests/media_plugin.c -o "$STREAMING_TEST_MEDIA_PLUGIN"
fi
if [[ -z "${STREAMING_TEST_OUTCOMES_PLUGIN:-}" ]]; then
    export STREAMING_TEST_OUTCOMES_PLUGIN="$work/outcomes.so"
    "$cc" -std=c11 -fPIC -shared -I../include ../tests/outcomes.c -o "$STREAMING_TEST_OUTCOMES_PLUGIN"
fi
if [[ -z "${STREAMING_TEST_REJECTED_PLUGIN:-}" ]]; then
    export STREAMING_TEST_REJECTED_PLUGIN="$work/rejected_plugin.so"
    "$cc" -std=c11 -fPIC -shared -I../include ../tests/rejected_plugin.c -o "$STREAMING_TEST_REJECTED_PLUGIN"
fi
swift test "${swift_flags[@]}"
"$cc" -std=c11 -I../include ../tests/conformance.c "$archive" -lpthread -ldl -lm -o "$work/c-host"
"$work/c-host" "$STREAMING_TEST_SWIFT_PLUGIN"
