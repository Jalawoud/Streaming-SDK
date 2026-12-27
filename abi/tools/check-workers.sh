#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
lib=$(cd "${STREAMING_ABI_LIB_DIR:-target/debug}" && pwd -P)
export STREAMING_ABI_LIBRARY="$lib/libstreaming_abi.so" LD_LIBRARY_PATH="$lib:${LD_LIBRARY_PATH:-}"
export PYTHONDONTWRITEBYTECODE=1
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
python3 src/session/worker_test.py
cc -std=c11 -Wall -Wextra -Werror -Iinclude src/encoder/roundtrip.c -L"$lib" -lstreaming_abi -o "$scratch/native"
"$scratch/native" > "$scratch/native.h264"
python3 src/encoder/worker_roundtrip.py "$STREAMING_ABI_LIBRARY" > "$scratch/worker.h264"
for mode in worker native; do
    ffmpeg -v error -f h264 -i "$scratch/$mode.h264" -frames:v 1 -pix_fmt rgba -f rawvideo "$scratch/$mode.rgba"
    test "$(wc -c < "$scratch/$mode.rgba")" = 49152
done
cmp "$scratch/native.rgba" "$scratch/worker.rgba"
python3 src/registry/managed.py "$STREAMING_ABI_LIBRARY" --loopback
