#!/usr/bin/env bash
# Exercise both native roles, the SDK 0.7 bridge and the actual C fixtures.
set -euo pipefail
cd "$(dirname "$0")/.."
build=${1:-build/verify}
mkdir -p "$build"
build=$(cd "$build" && pwd -P)
export CARGO_TARGET_DIR="$build/rust"
cc=${CC:-cc}
cmake -S . -B "$build/native" -DCMAKE_BUILD_TYPE=Release \
    -DVIBESHINE_PORTABLE_TESTS=ON -DVIBESHINE_BUILD_JVM="${VIBESHINE_BUILD_JVM:-OFF}"
cmake --build "$build/native" --parallel "${CMAKE_BUILD_PARALLEL_LEVEL:-4}"
ctest --test-dir "$build/native" --output-on-failure
export VIBESHINE_TEST_PORTABLE_PLUGIN="$build/native/libvibeshine_c_plugin.so"
export VIBESHINE_TEST_PORTABLE_MEDIA="$build/native/libvibeshine_media_plugin.so"
export VIBESHINE_TEST_PORTABLE_OUTCOMES="$build/outcomes.so"
export VIBESHINE_TEST_PORTABLE_REJECTED="$build/native/libvibeshine_rejected_plugin.so"
export VIBESHINE_TEST_PORTABLE_MEDIA_ONLY="$build/media-only.so"
export VIBESHINE_TEST_PORTABLE_DEPENDENCY="$build/dependency.so"
"$cc" -std=c11 -Wall -Wextra -Werror -fPIC -shared -Iinclude tests/outcomes.c \
    -o "$VIBESHINE_TEST_PORTABLE_OUTCOMES"
"$cc" -std=c11 -Wall -Wextra -Werror -fPIC -shared -Iinclude -DVS_TEST_MEDIA_ONLY=1 \
    tests/rejected_plugin.c -o "$VIBESHINE_TEST_PORTABLE_MEDIA_ONLY"
"$cc" -std=c11 -Wall -Wextra -Werror -fPIC -shared -Iinclude tests/dependency.c \
    "$VIBESHINE_TEST_PORTABLE_PLUGIN" -o "$VIBESHINE_TEST_PORTABLE_DEPENDENCY"
cargo test --locked --offline -- --include-ignored
cargo test --manifest-path session/Cargo.toml --locked --offline -- --include-ignored
cargo build --locked --offline --example rust_session_plugin
cargo build --manifest-path session/Cargo.toml --locked --offline --example portable_hooks
for plugin in "$build/native/libvibeshine_cpp_plugin.so" \
              "$build/rust/debug/examples/"lib{rust_session_plugin,portable_hooks}.so; do
    "$build/native/vibeshine_c_conformance" "$plugin"
    "$build/native/vibeshine_cpp_conformance" "$plugin" "$VIBESHINE_TEST_PORTABLE_MEDIA"
    VIBESHINE_TEST_PORTABLE_PLUGIN="$plugin" cargo test --locked --offline --test rust_host -- --ignored
done
