#!/bin/sh
# Generate MSVC import libraries from the actual MinGW DLL exports.
# Keep both toolchains' import libraries in the same installed package.
set -eu
if [ "$#" != 1 ] || [ ! -f "$1/lib/libstreaming_portable.dll.a" ]; then
    echo "Expected the install prefix of a shared MinGW SDK" >&2
    exit 2
fi
prefix=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
for name in streaming_portable streaming_portable_jni; do
    dll="$prefix/bin/$name.dll"
    if [ "$name" = streaming_portable_jni ] && [ ! -f "$dll" ]; then
        continue
    fi
    llvm-readobj --coff-exports "$dll" > "$work/exports"
    grep -q '^Format: COFF-x86-64$' "$work/exports"
    {
        printf 'LIBRARY %s.dll\nEXPORTS\n' "$name"
        awk '$1 == "Name:" && $2 ~ /^vs_[a-z0-9_]+$/ { print $2; found=1 }
             END { if (!found) exit 1 }' "$work/exports"
    } > "$work/exports.def"
    llvm-dlltool -m i386:x86-64 -d "$work/exports.def" -l "$work/$name.dll.lib"
    cp "$work/$name.dll.lib" "$prefix/lib/"
done
