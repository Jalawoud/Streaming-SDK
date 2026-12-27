#!/bin/sh
set -eu
cd "$(dirname "$0")"
generated=$(mktemp)
trap 'rm -f "$generated"' EXIT
bindgen ../../include/streaming_sdk.h \
    --allowlist-type '^streaming_.*' --allowlist-function '^streaming_.*' \
    --allowlist-var '^STREAMING_.*' --no-layout-tests --rust-target 1.85 --rust-edition 2024 \
    --no-doc-comments --output "$generated" -- -DSTREAMING_NO_CATALOG
case "${1:-}" in
    --check) diff -u src/sys.rs "$generated" ;;
    "") cat "$generated" > src/sys.rs ;;
    *) echo "usage: sh generate.sh [--check]" >&2; exit 1 ;;
esac
