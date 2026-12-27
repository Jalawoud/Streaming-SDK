#!/usr/bin/env bash
# Produce a standalone source package and the matching native runtime.
set -euo pipefail
if [[ $# != 2 ]]; then
    echo "usage: $0 LIBRARY_DIRECTORY NEW_PACKAGE_DIRECTORY" >&2
    exit 2
fi
source_dir=$(cd "$(dirname "$0")" && pwd -P)
case $(uname -s) in
    Darwin) runtime=libstreaming_abi.dylib ;;
    Linux) runtime=libstreaming_abi.so ;;
    *) echo "Use a macOS or Linux toolchain." >&2; exit 2 ;;
esac
test -f "$1/$runtime"
mkdir "$2"
mkdir "$2/lib"
cp "$1/$runtime" "$2/lib/"
cp -R "$source_dir"/{Package.swift,README.md,Sources,Tests,test.sh} "$2/"
cp "$source_dir"/../../include/streaming*.h "$2/Sources/CStreaming/"
printf '#include "streaming_sdk.h"\n' > "$2/Sources/CStreaming/streaming_shim.h"
