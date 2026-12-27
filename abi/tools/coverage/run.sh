#!/usr/bin/env bash
# Run the standard conformance driver once against a trusted, instrumented SDK.
set -euo pipefail
if (( $# != 3 )); then
    echo "Usage: $0 LIBSTREAMING_ABI_SO RUSTDOC_TARGET NEW_OUTPUT_DIRECTORY" >&2
    exit 2
fi
library=$(realpath -e "$1")
docs=$(realpath -e "$2")
if [[ -n ${STREAMING_VECTORS:-} ]]; then
    STREAMING_VECTORS=$(realpath -e "$STREAMING_VECTORS")
fi
mkdir "$3"
out=$(cd "$3" && pwd -P)
cd "$(dirname "$0")/../.."
export STREAMING_ABI_LIB_DIR="${library%/*}" STREAMING_PROFILE_DIR="$out/raw"
if [[ $library != "$STREAMING_ABI_LIB_DIR/libstreaming_abi.so" ]]; then
    echo "Expected an instrumented libstreaming_abi.so" >&2
    exit 2
fi
export STREAMING_VECTORS="${STREAMING_VECTORS:-$PWD/tests/vectors.tsv}"
# Go's race runtime exits through libc and flushes the native LLVM counters.
export GOFLAGS="${GOFLAGS:-} -race" CGO_LDFLAGS="-L$STREAMING_ABI_LIB_DIR"
export CARGO_TARGET_DIR="$out/rust" CARGO_INCREMENTAL=0
export UseArtifactsOutput=true ArtifactsPath="$out/managed" UseSharedCompilation=false
export DOTNET_GENERATE_ASPNET_CERTIFICATE=false
mkdir "$out/tmp"
export TMPDIR="$out/tmp"
sha256sum "$library" "$STREAMING_VECTORS" > "$out/inputs.sha256"
tools/check-bindings.sh 2>&1 | tee "$out/bindings.log"
sha256sum --check "$out/inputs.sha256"
python3 -B tools/coverage/verify.py --library "$library" --target-dir "$docs" \
    --profiles "$out/raw" --output "$out/report" --require-all-domains
sha256sum --check "$out/inputs.sha256"
