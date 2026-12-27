#!/usr/bin/env bash
# Linux callback qualification against one prebuilt, all-feature SDK.
set -euo pipefail
suite=$(cd "$(dirname "$0")" && pwd -P)
abi=$(cd "$suite/../.." && pwd -P)
bindings=$abi/bindings
lib=$(cd "$abi" && cd "${STREAMING_ABI_LIB_DIR:-target/debug}" && pwd -P)
export STREAMING_ABI_LIB_DIR="$lib" STREAMING_ABI_LIBRARY="$lib/libstreaming_abi.so"
export LD_LIBRARY_PATH="$lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
test -r "$STREAMING_ABI_LIBRARY"
scratch=$(mktemp -d "${TMPDIR:-/tmp}/streaming-peers.XXXXXXXX")
scratch=$(cd "$scratch" && pwd -P)
trap 'rm -rf -- "$scratch"' EXIT
cd "$scratch"

# Compile once so every language gets the same providers. The manifest stem
# names the role, optionally followed by a package-specific identifier.
providers=()
build_media_fixture() {
    local package=$1 manifest=$2 id=$3 title=$4 source=$5
    shift 5
    local role=${manifest%%.*} extra=
    if [[ $role == desktop-input ]]; then
        extra=',"claims":["input.key.F8"]'
    fi
    mkdir -p "$package"
    cc -std=c11 -fPIC -shared -Wall -Wextra -Werror -pedantic -I"$abi/../client/include" \
        "$@" "$abi/src/native/$source" -o "$package/$id.so"
    printf '{"id":"%s","name":"%s","contract":"%s/1","version":"1.0.0"%s}\n' \
        "$id" "$title" "$role" "$extra" > "$package/$manifest.json"
    providers+=("$package/$id.so" "$package/$manifest.json")
}
build_media_fixture hook-package session-hooks.current core.session-hooks.current Hook media/observations/fixture.c
build_media_fixture frames-package desktop-input.test core.desktop-input.test Mapper mapper.c
build_media_fixture frames-package video-decode core.video-decode.test Decoder decoder.c
build_media_fixture layer-package video-filter core.video-filter.test Layer media/layers/provider.c -DSCHEDULED
build_media_fixture pad-package controller-source core.controller-source.test Pads media/pads/fixture.c -DLEVEL=3
build_media_fixture outputs-package audio-output.test core.audio-output.test Audio media/outputs/fixture.c -DMODE=2
build_media_fixture outputs-package data-output.test core.data-output.test Data media/outputs/fixture.c -DMODE=4
build_media_fixture stream host-provider core.host-provider.example Host media/stream/provider.c \
    '-DROLE="host-provider"' '-DTEST_LOG="/dev/null"' -DHOST
build_media_fixture stream session-provider core.session-provider.example Session media/stream/provider.c \
    '-DROLE="session-provider"' '-DTEST_LOG="/dev/null"'
build_media_fixture pacing-package video-pacing core.vrr Pacing graph.c -DREPLACEMENT

# Use the host C compiler's layout as the reference for pointer-sized tables.
cc -std=c11 -Wall -Wextra -Werror -pedantic -I"$abi/../client/include" -x c - -o sizes <<'C'
#include "provider_extensions.h"
#include <stdio.h>
int main(void) {
    printf("%zu %zu\n", sizeof(M7VideoLayerV2), sizeof(M7PadSourceExV2));
    return 0;
}
C
./sizes > table-sizes
sha256sum "$STREAMING_ABI_LIBRARY" "${providers[@]}" | tee hashes
if [[ ${STREAMING_REPAIR_SCENARIO:-0} == 1 ]]; then
    bash "$abi/tests/repair/prepare.sh"
fi

check_consumer() {
    local name=$1
    shift
    if [[ -n ${STREAMING_PROFILE_DIR:-} ]]; then
        source "$abi/tools/coverage/profile.sh" "$name" peers
    fi
    python3 -B "$suite/scenarios.py" "$@"
    if [[ ${STREAMING_REPAIR_SCENARIO:-0} == 1 ]]; then
        python3 -B "$abi/tests/repair/scenario.py" "$@"
    fi
    sha256sum --check --quiet hashes
    echo "$name passed audio, hooks, usbip, sound, clipboard, scheduling and native media"
}

if (($# == 0)); then set -- c cpp rust jvm python go csharp apple; fi
for binding in "$@"; do
    case "$binding" in
        c)
            cc -std=c11 -Wall -Wextra -Werror -pedantic -I"$abi/include" \
                "$suite/consumer.c" -L"$lib" -lstreaming_abi -o consumer-c
            check_consumer C ./consumer-c
            ;;
        cpp)
            c++ -std=c++17 -Wall -Wextra -Werror -pedantic -I"$abi/include" \
                -I"$bindings/cpp" "$suite/consumer.cpp" -L"$lib" -lstreaming_abi -o consumer-cpp
            check_consumer C++ ./consumer-cpp
            ;;
        rust)
            # The public binding is a small standalone crate. Do not rebuild
            # the SDK runtime or link the implementation crates into this test.
            cargo build --locked --no-default-features --manifest-path "$bindings/rust/Cargo.toml" \
                --target-dir "$scratch/rust"
            rustc --edition 2024 "$suite/consumer.rs" \
                --extern "streaming_sdk=$scratch/rust/debug/libstreaming_sdk.rlib" \
                -L "native=$lib" -o consumer-rust
            check_consumer Rust ./consumer-rust
            ;;
        jvm)
            kotlinc=${KOTLINC_EXECUTABLE:-$(command -v kotlinc)}
            cmake -S "$bindings/jvm" -B jvm -DBUILD_TESTING=OFF \
                -DSTREAMING_ABI_LIBRARY="$STREAMING_ABI_LIBRARY" -DKOTLINC_EXECUTABLE="$kotlinc"
            cmake --build jvm --parallel 2
            jars=jvm/streaming.jar:jvm/streaming-kt.jar
            javac -cp "$jars" -d . "$suite/Consumer.java"
            check_consumer Java java -XX:-UsePerfData -Xcheck:jni -Djava.library.path="$scratch/jvm" -cp "$jars:." Consumer
            "$kotlinc" -cp "$jars" -Werror -include-runtime -d consumer.jar "$suite/Consumer.kt"
            check_consumer Kotlin java -XX:-UsePerfData -Xcheck:jni -Djava.library.path="$scratch/jvm" \
                -cp "$jars:consumer.jar" ConsumerKt
            ;;
        python)
            check_consumer Python env PYTHONPATH="$bindings/python" python3 -B "$suite/consumer.py"
            ;;
        go)
            (cd "$bindings/go" && CGO_ENABLED=1 CGO_LDFLAGS="-L$lib" GOWORK=off \
                go build -mod=readonly -o "$scratch/consumer-go" "$suite/consumer.go")
            check_consumer Go ./consumer-go
            ;;
        csharp)
            DOTNET_GENERATE_ASPNET_CERTIFICATE=false dotnet build "$suite/Consumer.csproj" --artifacts-path "$scratch/managed" \
                --disable-build-servers -p:RestoreSources="$scratch"
            check_consumer C# dotnet managed/bin/Consumer/debug/Consumer.dll
            ;;
        apple)
            swift build --package-path "$suite" --scratch-path "$scratch/swift" \
                -j 2 -Xlinker "-L$lib"
            check_consumer Swift "$scratch/swift/debug/PeersSwift"
            "${OBJC:-clang}" -Wall -Wextra -Werror -O2 \
                -I"$bindings/apple/Sources/StreamingObjC/include" \
                -I"${GNUSTEP_OBJC_INCLUDE:?Supply the directory containing GNUstep objc/ headers}" \
                "$bindings/apple/Sources/StreamingObjC/Endpoint.m" "$suite/Consumer.m" \
                -fexceptions -fobjc-exceptions -fconstant-string-class=NSConstantString \
                -lobjc -lgnustep-base -L"$lib" -lstreaming_abi -o consumer-objc
            check_consumer Objective-C ./consumer-objc
            ;;
        *) echo "Unknown binding $binding" >&2; exit 2 ;;
    esac
done
