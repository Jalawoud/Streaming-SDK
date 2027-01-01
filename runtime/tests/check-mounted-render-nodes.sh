#!/usr/bin/env bash
# Pass the test executable printed by cargo test --lib --no-run in runtime/.
# Reproduce per-device bind mounts without granting access to a GPU.
set -euo pipefail
binary=$(realpath -- "${1:?provide the runtime test binary}")
test -x "$binary"
case_name=video::tests::vaapi_discovers_individually_mounted_nodes
bwrap --die-with-parent --new-session --unshare-all --clearenv \
    --ro-bind /usr /usr --ro-bind /lib /lib --ro-bind-try /lib64 /lib64 \
    --ro-bind "$binary" /unit --proc /proc --dev /dev --tmpfs /tmp \
    --dev-bind /dev/null /dev/dri/renderD131 --dev-bind /dev/zero /dev/dri/renderD129 \
    --dev-bind /dev/null /dev/dri/card0 --dev-bind /dev/null /dev/dri/renderDx \
    --symlink /dev/null /dev/dri/renderD130 --file 0 /dev/dri/renderD128 \
    /unit --ignored --exact "$case_name" </dev/null |
    awk -v name="$case_name" '{print} $0 == "test "name" ... ok" {passed=1} END {exit !passed}'
