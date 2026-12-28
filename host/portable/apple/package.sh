#!/usr/bin/env bash
# Build universal macOS frameworks and a local Swift package. No signing identity is required.
set -euo pipefail
if [[ $# != 1 || -e $1 || -L $1 ]]; then
    echo "Usage: $0 NEW_PACKAGE_DIRECTORY" >&2
    exit 2
fi
apple=$(cd "$(dirname "$0")" && pwd -P)
sdk=$(cd "$apple/.." && pwd -P)
work=$(mktemp -d "${TMPDIR:-/tmp}/streaming-apple.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
work=$(cd "$work" && pwd -P)
export MACOSX_DEPLOYMENT_TARGET=12.0
SDKROOT=$(xcrun --sdk macosx --show-sdk-path)
export SDKROOT
version=$(awk -F'"' '/^version = / {print $2; exit}' "$sdk/Cargo.toml")
package="$work/package"
mkdir -p "$package"/{Examples,Tests,include}
# Keep C++ headers separate from the Objective-C umbrella imported by Swift.
cp "$sdk/include/streaming_portable.h" "$sdk/include/streaming_portable.hpp" "$package/include/"

make_framework_layout() {
    local name=$1 framework="$work/$1.framework" item
    local bundle="$framework/Versions/A"
    mkdir -p "$bundle"/{Modules,Resources}
    ln -s A "$framework/Versions/Current"
    for item in "$name" Modules Resources; do
        ln -s "Versions/Current/$item" "$framework/$item"
    done
    cat > "$bundle/Resources/Info.plist" <<EOF_PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
    <key>CFBundleIdentifier</key><string>org.streaming.$name</string>
    <key>CFBundleName</key><string>$name</string>
    <key>CFBundleExecutable</key><string>$name</string>
    <key>CFBundlePackageType</key><string>FMWK</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleSupportedPlatforms</key><array><string>MacOSX</string></array>
    <key>LSMinimumSystemVersion</key><string>$MACOSX_DEPLOYMENT_TARGET</string>
</dict></plist>
EOF_PLIST
}

assemble_framework() {
    local name=$1 framework="$work/$1.framework" archs
    local binary="$framework/Versions/A/$name"
    xcrun lipo -create "$work/$name-arm64" "$work/$name-x86_64" -output "$binary"
    archs=$(xcrun lipo -archs "$binary")
    [[ " $archs " == *" arm64 "* && " $archs " == *" x86_64 "* ]]
    xcodebuild -create-xcframework -framework "$framework" -output "$package/$name.xcframework"
}

# Share one set of Objective-C class definitions across the host and plugins.
make_framework_layout CStreamingPortable
bundle="$work/CStreamingPortable.framework/Versions/A"
mkdir "$bundle/Headers"
ln -s Versions/Current/Headers "$work/CStreamingPortable.framework/Headers"
cp "$sdk/include/streaming_portable.h" "$apple/include/"*.h "$bundle/Headers/"
cat > "$bundle/Modules/module.modulemap" <<'EOF_MODULE'
framework module CStreamingPortable {
    umbrella header "CStreamingPortable.h"
    export *
    module * { export * }
}
EOF_MODULE
cat > "$work/exports" <<'EOF_EXPORTS'
_vs_*
_VSExportPlugin
_VSErrorDomain
_OBJC_CLASS_$_VS*
_OBJC_METACLASS_$_VS*
EOF_EXPORTS
for arch in arm64 x86_64; do
    target="${arch/arm64/aarch64}-apple-darwin"
    cargo rustc --manifest-path "$sdk/Cargo.toml" --lib --crate-type staticlib \
        --offline --locked --release --target "$target" --target-dir "$work/cargo"
    xcrun clang -dynamiclib -arch "$arch" -O2 -Wall -Wextra -Werror \
        -fobjc-arc -fobjc-arc-exceptions -fblocks -framework Foundation -framework CoreVideo \
        -I"$sdk/include" -I"$apple/include" "$apple/StreamingPortableObjC.m" "$apple/Media.m" \
        "$work/cargo/$target/release/libstreaming_portable.a" \
        -install_name @rpath/CStreamingPortable.framework/Versions/A/CStreamingPortable \
        -current_version "$version" -compatibility_version 1.0 \
        -Wl,-u,_vs_abi_version -Wl,-dead_strip -Wl,-S \
        -Xlinker -exported_symbols_list -Xlinker "$work/exports" -o "$work/CStreamingPortable-$arch"
done
assemble_framework CStreamingPortable

# Swift classes also participate in the Objective-C runtime. A dynamic framework
# prevents duplicate class registrations when a Swift host loads a Swift plugin.
make_framework_layout StreamingPortable
modules="$work/StreamingPortable.framework/Versions/A/Modules/StreamingPortable.swiftmodule"
mkdir "$modules"
for arch in arm64 x86_64; do
    module="$modules/$arch-apple-macos"
    xcrun swiftc -swift-version 5 -target "$arch-apple-macosx$MACOSX_DEPLOYMENT_TARGET" \
        -O -whole-module-optimization -module-name StreamingPortable -enable-library-evolution -avoid-emit-module-source-info \
        -F "$work" -framework CStreamingPortable -emit-library -emit-module \
        -emit-module-path "$module.swiftmodule" -emit-module-interface-path "$module.swiftinterface" \
        -Xlinker -install_name -Xlinker @rpath/StreamingPortable.framework/Versions/A/StreamingPortable \
        -Xlinker -current_version -Xlinker "$version" -Xlinker -compatibility_version -Xlinker 1.0 \
        "$sdk/swift/Sources/StreamingPortable/"*.swift -o "$work/StreamingPortable-$arch"
done
assemble_framework StreamingPortable
cp "$apple/Package.swift.in" "$package/Package.swift"
cp -R "$sdk/swift/Examples/SwiftController" "$package/Examples/"
cp -R "$sdk/swift/Tests/StreamingPortableTests" "$package/Tests/"
cp "$apple/examples/Controller.m" "$apple/examples/Host.cpp" "$package/Examples/"
cp "$sdk/cpp/session_plugin.cpp" "$package/Examples/Controller.cpp"
cp -R "$apple/examples/SessionTool" "$package/Examples/"
cp "$apple/README.md" "$package/"
mkdir -p "$(dirname "$1")"
mv "$package" "$1"
printf 'Created the StreamingPortable package in %s\n' "$1"
