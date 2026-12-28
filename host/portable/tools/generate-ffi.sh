#!/bin/sh
# Reproduce the checked-in raw declarations. Consumer builds need no clang.
# cargo install --locked bindgen-cli --version 0.73.2
set -eu
cd "$(dirname "$0")/.."
test "$(bindgen --version)" = "bindgen 0.73.2"
tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT
bindgen include/streaming_portable.h --allowlist-type 'vs_.*' --allowlist-var 'VS_.*' \
  --ignore-functions --with-derive-default --no-layout-tests --no-doc-comments \
  --rust-target 1.85 --rust-edition 2024 --output "$tmp"
# Macro constants have no intrinsic type in C. Match their Rust use sites.
sed -e '/^pub const VS_OK:/,/^pub const VS_DENIED:/s/: u32/: i32/' \
  -e '/^pub const VS_MAX_BYTES:/s/: u32/: usize/' "$tmp" > src/raw.rs
