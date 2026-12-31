#!/bin/bash
# Use disposable protected storage, loopback only, and no host system sockets.
set -euo pipefail
test "$#" -eq 2 || { echo "usage: bash service.sh HOST STATE_BROKER"; exit 2; }
bwrap --die-with-parent --unshare-all --uid 0 --gid 0 --new-session --clearenv \
    --setenv PATH /usr/bin:/bin --setenv HOME /tmp --ro-bind /usr /usr \
    --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib /lib64 \
    --proc /proc --dev /dev --tmpfs /run --tmpfs /var --dir /var/lib --tmpfs /tmp \
    --ro-bind "$1" /host --ro-bind "$2" /broker --ro-bind "$(dirname "$0")" /tests \
    -- /bin/bash -ec '
        python3 -B /tests/loopback.py /host "$1" --portable
        export STREAMING_WEB_DIR=/tmp
        echo fixture > /tmp/index.html
        mkdir -m 755 /tmp/public
        mkdir -m 700 /tmp/private
        ln -s /tmp/private /tmp/alias
        for bad in /tmp/public /tmp/alias relative; do
            if timeout 5 /host serve --portable "$bad" 2>/tmp/errors; then exit 1; fi
            grep -q "portable state needs" /tmp/errors
        done
        if timeout 5 /host serve --portable /tmp/private --greeter-client "$(printf %064d 0)" 2>/tmp/errors; then exit 1; fi
        grep -q "portable host cannot" /tmp/errors
        /broker protect-core 0 &
        broker=$!
        trap "kill $broker 2>/dev/null || :" EXIT
        for i in {1..100}; do
            test -S /run/vibeshine-protected/core.sock && break
            kill -0 "$broker"
            sleep .05
        done
        python3 -B /tests/supervised.py /host
    ' fixture "${HOST_NAME_EXPECTED:-Streaming Host}"
