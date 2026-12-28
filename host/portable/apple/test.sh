#!/usr/bin/env bash
# Test the exact headers, module map, dylib and Swift sources in the package.
set -euo pipefail
if [[ $# -gt 1 ]]; then
    echo "Usage: $0 [PACKAGE_DIRECTORY]" >&2
    exit 2
fi
apple=$(cd "$(dirname "$0")" && pwd -P)
sdk=$(cd "$apple/.." && pwd -P)
work=$(mktemp -d "${TMPDIR:-/tmp}/streaming-apple-test.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
work=$(cd "$work" && pwd -P)
package=${1:-"$work/package"}
if [[ $# == 0 ]]; then
    "$apple/package.sh" "$package"
fi
package=$(cd "$package" && pwd -P)
frameworks=("$package"/CStreamingPortable.xcframework/macos-*)
framework="${frameworks[0]}/CStreamingPortable.framework"
headers="$framework/Headers"
cmp "$headers/streaming_portable.h" "$package/include/streaming_portable.h"
archs=$(xcrun lipo -archs "$framework/CStreamingPortable")
[[ " $archs " == *" arm64 "* && " $archs " == *" x86_64 "* ]]
export MACOSX_DEPLOYMENT_TARGET=12.0
flags=(-O2 -Wall -Wextra -Werror -F"${frameworks[0]}" -framework CStreamingPortable
       -Xlinker -rpath -Xlinker "${frameworks[0]}")
objc=(-fobjc-arc -fobjc-arc-exceptions -fblocks -framework Foundation -framework CoreVideo)
xcrun clang -dynamiclib -I"$headers" "$sdk/tests/session_plugin.c" -o "$work/CController.dylib"
xcrun clang -dynamiclib -I"$headers" "$sdk/tests/media_plugin.c" -o "$work/CObserver.dylib"
export STREAMING_TEST_OUTCOMES_PLUGIN="$work/COutcomes.dylib"
xcrun clang -dynamiclib -I"$headers" "$sdk/tests/outcomes.c" -o "$STREAMING_TEST_OUTCOMES_PLUGIN"
export STREAMING_TEST_REJECTED_PLUGIN="$work/CRejected.dylib"
xcrun clang -dynamiclib -I"$headers" "$sdk/tests/rejected_plugin.c" -o "$STREAMING_TEST_REJECTED_PLUGIN"
xcrun clang -dynamiclib "${flags[@]}" "${objc[@]}" "$package/Examples/Controller.m" -o "$work/ObjCController.dylib"
xcrun clang "${flags[@]}" "${objc[@]}" "$apple/tests/Conformance.m" -o "$work/objc-conformance"
xcrun clang "${flags[@]}" -I"$headers" "$sdk/tests/conformance.c" -o "$work/c-conformance"
xcrun clang "${flags[@]}" "${objc[@]}" "$apple/tests/Observe.m" -o "$work/objc-observe"
xcrun clang++ -std=c++17 -dynamiclib -I"$package/include" "$package/Examples/Controller.cpp" -o "$work/CppController.dylib"
xcrun clang++ -std=c++17 "${flags[@]}" -I"$package/include" "$package/Examples/Host.cpp" -o "$work/cpp-host"
xcrun clang++ -std=c++17 "${flags[@]}" -I"$package/include" "$sdk/cpp/conformance.cpp" -o "$work/cpp-conformance"
"$work/objc-observe" "$work/CObserver.dylib"
"$work/c-conformance" "$work/ObjCController.dylib" "$STREAMING_TEST_REJECTED_PLUGIN"
"$work/cpp-conformance" "$work/ObjCController.dylib" "$work/CObserver.dylib" "$STREAMING_TEST_REJECTED_PLUGIN"
"$work/objc-conformance" "$work/CController.dylib" "$work/ObjCController.dylib" "$work/CppController.dylib"
swiftflags=(--package-path "$package" --scratch-path "$work/swift")
swift build "${swiftflags[@]}" --product SwiftController
bin=$(swift build "${swiftflags[@]}" --show-bin-path)
export STREAMING_TEST_C_PLUGIN="$work/CController.dylib"
export STREAMING_TEST_MEDIA_PLUGIN="$work/CObserver.dylib"
export STREAMING_TEST_SWIFT_PLUGIN="$bin/libSwiftController.dylib"
swift test "${swiftflags[@]}"
"$work/c-conformance" "$STREAMING_TEST_SWIFT_PLUGIN"
"$work/cpp-conformance" "$STREAMING_TEST_SWIFT_PLUGIN"
"$work/objc-conformance" "$STREAMING_TEST_SWIFT_PLUGIN"
for plugin in "$work"/{C,Cpp,ObjC}Controller.dylib "$STREAMING_TEST_SWIFT_PLUGIN"; do
    [[ $("$work/cpp-host" "$plugin") == "Deadzone 4096" ]]
done
# A separate CLI client verifies SwiftPM product resolution and app runpaths.
swift run --package-path "$package/Examples/SessionTool" --scratch-path "$work/tool" \
    -Xlinker -rpath -Xlinker @executable_path SessionTool
