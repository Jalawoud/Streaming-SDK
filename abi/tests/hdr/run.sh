#!/usr/bin/env bash
# Qualify the real C runtime using only CPU-backed test images.
set -euo pipefail
suite=$(cd "$(dirname "$0")" && pwd -P)
abi=$(cd "$suite/../.." && pwd -P)
bindings=$abi/bindings
lib=$(cd "$abi" && cd "${STREAMING_ABI_LIB_DIR:-target/debug}" && pwd -P)
export STREAMING_ABI_LIB_DIR="$lib" STREAMING_ABI_LIBRARY="$lib/libstreaming_abi.so"
test -r "$STREAMING_ABI_LIBRARY"
scratch=$(mktemp -d "${TMPDIR:-/tmp}/streaming-hdr.XXXXXXXX")
scratch=$(cd "$scratch" && pwd -P)
trap 'rm -rf -- "$scratch"' EXIT
cd "$scratch"

# Every driver and VFX symbol resolved by the SDK comes from this one image.
runtime=$scratch/runtime
mkdir -p runtime/{nvvfx/libs,nvidia_vfx.libs}
cc -std=c11 -Wall -Wextra -Werror -pedantic -fPIC -shared \
    "$abi/src/hdr/fixture.c" -o fixture.so
ln -s "$scratch/fixture.so" runtime/libcuda.so.1
ln -s "$scratch/fixture.so" runtime/nvidia_vfx.libs/libcudart-256e6409.so.12.9.79
for name in libnppc.so.12 libnppial.so.12 libnppicc.so.12 libnppidei.so.12 \
    libnppig.so.12 libcudnn.so.9 libNVCVImage.so libnvngxruntime.so \
    libVideoFXLocal.so libVideoFX.so libnvVFXTrueHDR.so libnvidia-ngx-truehdr.so.1.2.3; do
    ln -s "$scratch/fixture.so" "runtime/nvvfx/libs/$name"
done
sha256sum "$STREAMING_ABI_LIBRARY" fixture.so | tee hashes

# Width 20 makes the fixture reject packed allocations. The SDK retries with
# padded private images. Every path must deliver 0xcb from the same 0x34 input.
tuning='{"enabled":true,"sdr_brightness":0,"contrast":0,"saturation":0,"middle_gray":50,"peak_brightness":1000}'
printf '{"context":"gpu","width":16,"height":16,"settings":%s}' "$tuning" > private.json
for width in 16 20; do
    printf '{"context":"gpu","input":"sdr","output":"pq","width":%s,"height":16,"settings":%s}' \
        "$width" "$tuning" > "packed-$width.json"
done
printf '{"frame":"work","settings":%s}' "$tuning" > frame.json
printf '\313' > expected

run_consumer() {
    local name=$1
    shift
    if [[ -n ${STREAMING_PROFILE_DIR:-} ]]; then
        source "$abi/tools/coverage/profile.sh" "$name" hdr
    fi
    local -a trace=()
    if getconf GNU_LIBC_VERSION >/dev/null 2>&1; then
        trace=(LD_DEBUG=libs "LD_DEBUG_OUTPUT=$scratch/$name.loader")
    fi
    env "${trace[@]}" VIBESHINE_TRUEHDR_RUNTIME="$runtime" CUDA_VISIBLE_DEVICES= \
        LD_LIBRARY_PATH="$runtime:$lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" "$@" > "$name.output"
    cmp expected "$name.output"
    if ((${#trace[@]})); then
        grep -Fq "calling init: $STREAMING_ABI_LIBRARY" "$name".loader.*
        grep -Fq "calling init: $runtime/nvidia_vfx.libs/libcudart-" "$name".loader.*
        grep -Fq "trying file=$runtime/libcuda.so.1" "$name".loader.*
    fi
    sha256sum --check --quiet hashes
    echo "$name passed HDR image, callback and ownership checks"
}

if (($# == 0)); then set -- c cpp rust jvm python go csharp apple; fi
for binding in "$@"; do
    case "$binding" in
        c)
            cc -std=c11 -pedantic -Wall -Wextra -Werror -I"$abi/include" "$suite/consumer.c" \
                -L"$lib" -lstreaming_abi -o consumer-c
            run_consumer C ./consumer-c
            ;;
        cpp)
            c++ -std=c++17 -Wall -Wextra -Werror -pedantic -I"$abi/include" -I"$bindings/cpp" \
                "$suite/consumer.cpp" -L"$lib" -lstreaming_abi -o consumer-cpp
            run_consumer C++ ./consumer-cpp
            ;;
        rust)
            cargo build --locked --no-default-features --manifest-path "$bindings/rust/Cargo.toml" \
                --target-dir "$scratch/rust"
            rustc --edition 2024 "$suite/consumer.rs" \
                --extern "streaming_sdk=$scratch/rust/debug/libstreaming_sdk.rlib" \
                -L "native=$lib" -o consumer-rust
            run_consumer Rust ./consumer-rust
            ;;
        jvm)
            kotlinc=${KOTLINC_EXECUTABLE:-$(command -v kotlinc)}
            cmake -S "$bindings/jvm" -B jvm -DBUILD_TESTING=OFF \
                -DSTREAMING_ABI_LIBRARY="$STREAMING_ABI_LIBRARY" -DKOTLINC_EXECUTABLE="$kotlinc"
            cmake --build jvm --parallel 2
            jars=jvm/streaming.jar:jvm/streaming-kt.jar:.
            javac -cp "$jars" -d . "$suite/Consumer.java"
            run_consumer Java java -Xcheck:jni "-Djava.library.path=$scratch/jvm" -cp "$jars" Consumer
            "$kotlinc" -cp "$jars" -Werror -include-runtime -d consumer.jar "$suite/Consumer.kt"
            run_consumer Kotlin java -Xcheck:jni "-Djava.library.path=$scratch/jvm" \
                -cp "$jars:consumer.jar" ConsumerKt
            ;;
        python)
            run_consumer Python env PYTHONPATH="$bindings/python" PYTHONOPTIMIZE=0 python3 -B "$suite/consumer.py"
            ;;
        go)
            (cd "$bindings/go" && CGO_ENABLED=1 CGO_LDFLAGS="-L$lib" GOWORK=off \
                go build -mod=readonly -o "$scratch/consumer-go" "$suite/consumer.go")
            run_consumer Go ./consumer-go
            ;;
        csharp)
            dotnet build "$suite/Consumer.csproj" --artifacts-path "$scratch/managed" \
                --disable-build-servers -p:RestoreSources="$scratch"
            run_consumer C# dotnet managed/bin/Consumer/debug/Consumer.dll
            ;;
        apple)
            swift build --package-path "$suite" --scratch-path "$scratch/swift" \
                -j 2 -Xlinker "-L$lib"
            run_consumer Swift "$scratch/swift/debug/HdrSwift"
            "${OBJC:-clang}" -Wall -Wextra -Werror -O2 \
                -I"$bindings/apple/Sources/StreamingObjC/include" \
                -I"${GNUSTEP_OBJC_INCLUDE:?Supply the directory containing GNUstep objc/ headers}" \
                "$bindings/apple/Sources/StreamingObjC/Endpoint.m" "$suite/Consumer.m" \
                -fexceptions -fobjc-exceptions -fconstant-string-class=NSConstantString \
                -lobjc -lgnustep-base -L"$lib" -lstreaming_abi -o consumer-objc
            run_consumer Objective-C ./consumer-objc
            ;;
        *) echo "Unknown binding $binding" >&2; exit 2 ;;
    esac
done
