#!/usr/bin/env bash
# Test the provided C ABI library directly, without building a second SDK.
set -euo pipefail
if [[ -n "${STREAMING_VECTORS:-}" && "$STREAMING_VECTORS" != /* ]]; then
    export STREAMING_VECTORS="$PWD/$STREAMING_VECTORS"
fi
lib=$(cd "${1:-$(dirname "$0")/lib}" && pwd -P)
cd "$(dirname "$0")"
scratch=$(mktemp -d "${TMPDIR:-/tmp}/streaming-apple.XXXXXXXX")
trap 'rm -rf -- "$scratch"' EXIT
case $(uname -s) in
    Darwin)
        test -f "$lib/libstreaming_abi.dylib"
        export DYLD_LIBRARY_PATH="$lib${DYLD_LIBRARY_PATH:+:$DYLD_LIBRARY_PATH}"
        objc=(-fobjc-arc -fobjc-arc-exceptions -framework Foundation)
        ;;
    Linux)
        test -f "$lib/libstreaming_abi.so"
        export LD_LIBRARY_PATH="$lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
        if [[ -n "${GNUSTEP_OBJC_INCLUDE:-}" ]]; then
            objc=(-I"$GNUSTEP_OBJC_INCLUDE" -fexceptions -fobjc-exceptions
                  -fconstant-string-class=NSConstantString -lobjc -lgnustep-base)
        else
            echo "Linux Swift only. Set GNUSTEP_OBJC_INCLUDE to enable GNUstep tests." >&2
        fi
        ;;
    *) echo "Use a macOS or Linux toolchain." >&2; exit 2 ;;
esac
if [[ -n ${STREAMING_PROFILE_DIR:-} ]]; then
    source ../../tools/coverage/profile.sh swift suite
fi
swift test -j 2 --scratch-path "$scratch/swift" -Xlinker "-L$lib" -Xlinker -rpath -Xlinker "$lib"
if [[ -n "${objc[0]:-}" ]]; then
    "${OBJC:-clang}" -Wall -Wextra -Werror -O2 -ISources/StreamingObjC/include \
        Sources/StreamingObjC/Endpoint.m Tests/ObjC/*.m "${objc[@]}" \
        -L"$lib" -lstreaming_abi -Wl,-rpath,"$lib" -o "$scratch/objc"
    if [[ -n ${STREAMING_PROFILE_DIR:-} ]]; then
        source ../../tools/coverage/profile.sh objc suite
    fi
    if [[ ${STREAMING_TEST_STATE:-1} == 0 ]]; then
        "$scratch/objc" --bridge-only
    else
        "$scratch/objc"
    fi
    echo "Objective-C conformance passed"
fi
