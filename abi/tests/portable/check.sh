#!/usr/bin/env bash
# Linux qualification. Compile the standalone plugin exactly once. Each
# independent consumer uses that binary and the same prebuilt C runtime.
set -euo pipefail
suite=$(cd "$(dirname "$0")" && pwd -P)
abi=$(cd "$suite/../.." && pwd -P)
bindings=$abi/bindings
lib=$(cd "$abi" && cd "${STREAMING_ABI_LIB_DIR:-target/debug}" && pwd -P)
export STREAMING_ABI_LIB_DIR="$lib" STREAMING_ABI_LIBRARY="$lib/libstreaming_abi.so"
export LD_LIBRARY_PATH="$lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
test -r "$STREAMING_ABI_LIBRARY"
scratch=$(mktemp -d "${TMPDIR:-/tmp}/streaming-portable.XXXXXXXX")
scratch=$(cd "$scratch" && pwd -P)
trap 'rm -rf -- "$scratch"' EXIT
cd "$scratch"
plugin=$scratch/session.so
portable=$abi/../host/portable
cc -std=c11 -Wall -Wextra -Werror -fPIC -shared -I"$portable/include" \
    "$portable/tests/session_plugin.c" -o "$plugin"
sha256sum "$STREAMING_ABI_LIBRARY" "$plugin" | tee hashes

# Requests are read as bytes, including the LF terminating an empty phase
# query. Each consumer emits only the concatenated unmodified SDK responses.
printf '%s' '{"invoke":[{"interface":"example.session","major":1,"operation":"phase"}]}' > config
printf '%s' '"module"' > load
printf '%s\n' '{"interface":"example.session","major":1,"operation":"phase","capacity":1}' > invoke
cat > event <<'JSON'
{"stream":{"session_id":1,"generation":4,"resuming":false,"app_id":3,
"width":640,"height":480,"fps":60,"bitrate_bps":1000000,"codec":"H264",
"bit_depth":"Eight","chroma":"Yuv420","hdr_requested":false,"audio":true,
"audio_duration_ms":5,"controller":true,"haptics_pcm":false},"phase":3}
JSON
: > close
{
    printf '%s' '{"result":{"action":"fulfilled","value":{"prepare":true,"event":true,"invoke":true,"observe":false}},"rollback":null}'
    printf '%s\n\000' '{"action":"fulfilled","value":1}'
    printf '%s' '{"action":"fulfilled","value":null}'
    printf '%s\n\003' '{"action":"fulfilled","value":1}'
    printf '%s' '{"action":"fulfilled","value":null}'
} > expected

check_consumer() {
    local name=$1
    shift
    if [[ -n ${STREAMING_PROFILE_DIR:-} ]]; then
        source "$abi/tools/coverage/profile.sh" "$name" portable
    fi
    local -a methods=(load invoke event invoke close)
    "$@" "$plugin" "${methods[@]}" > "$name.reply"
    cmp expected "$name.reply"
    if [[ -n ${STREAMING_METHOD_REPORT_DIR:-} ]]; then
        printf 'portable\t%s\tok\n' "${methods[@]}" > "$STREAMING_METHOD_REPORT_DIR/$name.portable.tsv"
    fi
    sha256sum --check --quiet hashes
    echo "$name passed with phase 0 at startup and 3 after VS_CONNECTED"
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
            dotnet build "$suite/Consumer.csproj" --artifacts-path "$scratch/managed" \
                --disable-build-servers -p:RestoreSources="$scratch"
            check_consumer C# dotnet managed/bin/Consumer/debug/Consumer.dll
            ;;
        apple)
            swift build --package-path "$suite" --scratch-path "$scratch/swift" \
                -j 2 -Xlinker "-L$lib"
            check_consumer Swift "$scratch/swift/debug/PortableSwift"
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
