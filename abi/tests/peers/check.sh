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
if [[ -n ${STREAMING_PEER_REPORT_DIR:-} ]]; then
    mkdir -p "$STREAMING_PEER_REPORT_DIR"
    STREAMING_PEER_REPORT_DIR=$(cd "$STREAMING_PEER_REPORT_DIR" && pwd -P)
fi
if [[ -n ${STREAMING_PEER_DETAILS_DIR:-} ]]; then
    mkdir -p "$STREAMING_PEER_DETAILS_DIR"
    STREAMING_PEER_DETAILS_DIR=$(cd "$STREAMING_PEER_DETAILS_DIR" && pwd -P)
fi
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
    elif [[ $role == video-pacing && $source == graph.c ]]; then
        extra=',"liveSettings":["lead_us"],"settings":[{"key":"lead_us","kind":"integer","label":"Lead","min":1,"max":10000,"default":9000}]'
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
mkdir plan-package
cc -std=c11 -fPIC -shared -Wall -Wextra -Werror -pedantic -I"$abi/../client/include" \
    "$abi/../client/examples/draw/plan.c" -o plan-package/core.video-draw.plan.so
cp "$abi/../client/examples/draw/video-draw.plan.json" plan-package/
providers+=(plan-package/core.video-draw.plan.so plan-package/video-draw.plan.json)
cc -std=c11 -fPIC -shared -Wall -Wextra -Werror -pedantic -I"$abi/../client/include" \
    "$abi/../client/examples/decoder/policy.c" -o plan-package/core.video-decode.policy.so
cp "$abi/../client/examples/decoder/video-decode.policy.json" plan-package/
providers+=(plan-package/core.video-decode.policy.so plan-package/video-decode.policy.json)
build_media_fixture pad-package controller-source core.controller-source.test Pads media/pads/fixture.c -DLEVEL=3
mkdir assist-package
cc -std=c11 -fPIC -shared -Wall -Wextra -Werror -pedantic -I"$abi/../client/include" \
    "$abi/../client/examples/controllers/assist.c" -o assist-package/core.controller-source.assist.so
cp "$abi/../client/examples/controllers/controller-source.assist.json" assist-package/controller-source.json
providers+=(assist-package/core.controller-source.assist.so assist-package/controller-source.json)
build_media_fixture outputs-package audio-output.test core.audio-output.test Audio media/outputs/fixture.c -DMODE=2
build_media_fixture metered-package audio-output.test core.audio-output.test Audio media/outputs/fixture.c -DMODE=8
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
    printf("%zu %zu\n", sizeof(StreamingVideoLayerV2), sizeof(StreamingPadSourceExV2));
    return 0;
}
C
./sizes > table-sizes
# Keep private installer calls out of every consumer's coverage report.
LLVM_PROFILE_FILE="$scratch/player-setup-%p-%m.profraw" \
    python3 -B "$suite/signed_player_cases.py" "$abi"
providers+=(player-modules/pins.json player-modules/pins.installed/*/*/{*.so,state.json})
if [[ ${STREAMING_LOOPBACK_SCENARIO:-0} == 1 ]]; then
    fixture=../../../runtime/native/tests
    build_media_fixture client-stream host-provider core.host-provider.test Host \
        "$fixture/stream_provider.c" '-DSLOT="host-provider"'
    build_media_fixture client-stream session-provider core.session-provider.test Session \
        "$fixture/stream_provider.c" '-DSLOT="session-provider"'
    build_media_fixture client-stream data-output core.data-output.test Data \
        "$fixture/data_output.c" '-DSLOT="data-output"' '-DSUFFIX="test"'
fi
if [[ ${STREAMING_WORKER_SCENARIO:-0} == 1 ]]; then
    cc -std=c11 -Wall -Wextra -Werror -pedantic "$suite/worker_echo.c" -o worker-echo
    # The private provider links only the worker SDK. Every application
    # consuming this fixture must still use the shared C library under test.
    CARGO_PROFILE_DEV_DEBUG=0 cargo build --locked --manifest-path "$abi/../host/Cargo.toml" \
        -p streaming-host-sdk --lib --features worker --target-dir "$scratch/worker-build" \
        --message-format=json > "$scratch/artifacts.jsonl"
    python3 -B "$suite/build_workers.py" "$scratch/artifacts.jsonl"
    LLVM_PROFILE_FILE="$scratch/app-setup-%p-%m.profraw" \
        python3 -B "$suite/signed_encoder_cases.py" "$abi"
    providers+=(worker-echo worker-encoder worker-application signed-workers/*)
fi
portable=$abi/../host/portable
cc -std=c11 -Wall -Wextra -Werror -pedantic -fPIC -shared -I"$portable/include" \
    "$portable/tests/session_plugin.c" -o session.so
providers+=(session.so)
if [[ -n ${STREAMING_TEST_I915_NODE:-} ]]; then
    cc -std=c11 -Wall -Wextra -Werror -fPIC -shared "$suite/fixture/processor_gpu.c" \
        $(pkg-config --cflags --libs libdrm) -o libpeer_gpu.so
    providers+=(libpeer_gpu.so)
    if [[ ${STREAMING_WORKER_SCENARIO:-0} == 1 ]]; then providers+=(worker-processor); fi
fi
# The headless test host supplies linked C tables rather than an SDK. Keep its
# sample entry symbols private so they cannot satisfy dynamic plugin lookups.
printf '{ global: peer_slot; local: *; };\n' > slots.map
cc -std=c11 -Wall -Wextra -Werror -pedantic -fPIC -shared -DREPLACEMENT \
    -I"$portable/include" "$portable/tests/session_plugin.c" \
    -I"$abi/../client/include" "$suite/fixture/slots.c" "$abi/src/native/"{graph,renderer}.c \
    -Wl,--version-script=slots.map -o libpeer_fixture.so
source "$abi/tests/hdr/prepare.sh"
providers+=(libpeer_fixture.so fixture.so)
export LD_LIBRARY_PATH="$LD_LIBRARY_PATH:$scratch"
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
    local report="$scratch/$name.tsv"
    local details=
    if [[ -n ${STREAMING_PEER_DETAILS_DIR:-} ]]; then
        details="$scratch/$name.assertions.tsv"
    fi
    STREAMING_PEER_DETAILS="$details" STREAMING_PEER_REPORT="$report" python3 -B "$suite/scenarios.py" "$@"
    if [[ -e "$scratch/reference.tsv" ]]; then
        cmp "$scratch/reference.tsv" "$report"
    else
        cp "$report" "$scratch/reference.tsv"
    fi
    if [[ -n ${STREAMING_PEER_REPORT_DIR:-} ]]; then
        cp "$report" "$STREAMING_PEER_REPORT_DIR/$name.tsv"
    fi
    if [[ -n $details ]]; then
        if [[ -e "$scratch/reference.assertions.tsv" ]]; then
            cmp "$scratch/reference.assertions.tsv" "$details"
        else
            cp "$details" "$scratch/reference.assertions.tsv"
        fi
        cp "$details" "$STREAMING_PEER_DETAILS_DIR/$name.tsv"
    fi
    if [[ ${STREAMING_REPAIR_SCENARIO:-0} == 1 ]]; then
        local repair_report=
        if [[ -n ${STREAMING_METHOD_REPORT_DIR:-} ]]; then
            cp "$report" "$STREAMING_METHOD_REPORT_DIR/$name.peers.tsv"
            repair_report="$STREAMING_METHOD_REPORT_DIR/$name.repair.tsv"
        fi
        STREAMING_REPAIR_REPORT="$repair_report" python3 -B "$abi/tests/repair/scenario.py" "$@"
    fi
    sha256sum --check --quiet hashes
    echo "$name passed $(wc -l < "$report") scripted calls, including peer callbacks and native media"
}

if (($# == 0)); then set -- c cpp rust jvm python go csharp apple; fi
for binding in "$@"; do
    case "$binding" in
        c)
            cc -std=c11 -Wall -Wextra -Werror -pedantic -I"$abi/include" \
                "$suite/consumer.c" -L"$lib" -lstreaming_abi -L"$scratch" -lpeer_fixture -o consumer-c
            check_consumer C ./consumer-c
            ;;
        cpp)
            c++ -std=c++17 -Wall -Wextra -Werror -pedantic -I"$abi/include" \
                -I"$bindings/cpp" "$suite/consumer.cpp" -L"$lib" -lstreaming_abi -L"$scratch" -lpeer_fixture -o consumer-cpp
            check_consumer C++ ./consumer-cpp
            ;;
        rust)
            # The public binding is a small standalone crate. Do not rebuild
            # the SDK runtime or link the implementation crates into this test.
            cargo build --locked --no-default-features --manifest-path "$bindings/rust/Cargo.toml" \
                --target-dir "$scratch/rust"
            rustc --edition 2024 "$suite/consumer.rs" \
                --extern "streaming_sdk=$scratch/rust/debug/libstreaming_sdk.rlib" \
                -L "native=$lib" -L "native=$scratch" -o consumer-rust
            check_consumer Rust ./consumer-rust
            ;;
        jvm)
            kotlinc=${KOTLINC_EXECUTABLE:-$(command -v kotlinc)}
            cmake -S "$bindings/jvm" -B jvm -DBUILD_TESTING=OFF \
                -DSTREAMING_ABI_LIBRARY="$STREAMING_ABI_LIBRARY" -DKOTLINC_EXECUTABLE="$kotlinc"
            cmake --build jvm --parallel 2
            jars=jvm/streaming.jar:jvm/streaming-kt.jar
            jdk=${JAVA_HOME:-$(dirname "$(dirname "$(readlink -f "$(command -v javac)")")")}
            cc -std=c11 -Wall -Wextra -Werror -pedantic -fPIC -shared \
                -I"$jdk/include" -I"$jdk/include/linux" "$suite/fixture/jni.c" \
                -L"$scratch" -lpeer_fixture -o libpeer_jni.so
            javac -cp "$jars" -d . "$suite/Consumer.java"
            check_consumer Java java -XX:-UsePerfData -Xcheck:jni -Djava.library.path="$scratch/jvm" -cp "$jars:." Consumer
            "$kotlinc" -cp "$jars:." -Werror -include-runtime -d consumer.jar "$suite/Consumer.kt"
            check_consumer Kotlin java -XX:-UsePerfData -Xcheck:jni -Djava.library.path="$scratch/jvm" \
                -cp "$jars:consumer.jar:." ConsumerKt
            ;;
        python)
            check_consumer Python env PYTHONPATH="$bindings/python" python3 -B "$suite/consumer.py"
            ;;
        go)
            (cd "$bindings/go" && CGO_ENABLED=1 CGO_LDFLAGS="-L$lib -L$scratch" GOWORK=off \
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
                -j 2 -Xlinker "-L$lib" -Xlinker "-L$scratch"
            check_consumer Swift "$scratch/swift/debug/PeersSwift"
            "${OBJC:-clang}" -Wall -Wextra -Werror -O2 \
                -I"$bindings/apple/Sources/StreamingObjC/include" \
                -I"${GNUSTEP_OBJC_INCLUDE:?Supply the directory containing GNUstep objc/ headers}" \
                "$bindings/apple/Sources/StreamingObjC/Endpoint.m" "$suite/Consumer.m" \
                -fexceptions -fobjc-exceptions -fconstant-string-class=NSConstantString \
                -lobjc -lgnustep-base -L"$lib" -lstreaming_abi -L"$scratch" -lpeer_fixture -o consumer-objc
            check_consumer Objective-C ./consumer-objc
            ;;
        *) echo "Unknown binding $binding" >&2; exit 2 ;;
    esac
done
