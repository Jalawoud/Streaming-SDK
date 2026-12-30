#!/bin/sh
# GitHub's disposable Ubuntu runners restrict user namespaces. Authorize
# only the distro launcher when the stock runner lacks a working profile.
set -eu
test "${GITHUB_ACTIONS:-}" = true
test "${RUNNER_ENVIRONMENT:-}" = github-hosted
probe() {
    /usr/bin/bwrap --unshare-all --unshare-user --disable-userns --die-with-parent --cap-drop ALL \
        --ro-bind /usr /usr --symlink usr/lib /lib --symlink usr/lib64 /lib64 -- /usr/bin/true
}
if ! probe; then
    test "$(cat /proc/sys/kernel/apparmor_restrict_unprivileged_userns)" = 1
    # Load a temporary, path-specific userns exception. Do not change
    # the machine-wide setting, replace a loaded profile or relax the
    # worker's isolation flags. Fail if the full probe still cannot run.
    sudo apparmor_parser -a <<'PROFILE'
abi <abi/4.0>,
include <tunables/global>
profile streaming-ci-bwrap /usr/bin/bwrap flags=(unconfined) {
    userns,
}
PROFILE
    probe
fi
