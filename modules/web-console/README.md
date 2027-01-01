# Signed web console updates

The `host.management.console` module contains one complete static web build. The host still owns
the management API, HTTPS, authentication, file types and the phone pairing
route. Keep the bundled web directory installed as a recovery copy.

Only pin a trusted distribution publisher for this module. Its JavaScript runs
on the management origin with access to the signed-in operator's session. A
community plugin feed must never supply the console. Use a separate feed and
pin for each fork with a different API. The `web-console/1` contract requires the
current host API and Vite's root-relative, double-quoted entry references.
Bump the contract for incompatible API changes. Update the crate version when
shipping a new bundled baseline.

## Publish

Build the web project normally, then run these commands from the SDK root
with a signing key kept outside the feed. Choose a stable version higher than
the bundled version and all previous releases.

```sh
python3 modules/web-console/pack.py /path/to/web/dist /tmp/console.web
python3 modules/publish.py /path/to/feed /private/console.pem /tmp/console.web host.management.console web-console/1 any 0.1.1
```

The deterministic package is limited to 32 MiB and 4,096 regular files. The
packer checks the entry script and linked assets. The signed module must still
be tested against each supported host API.

## Use

Add `host.management.console` to the operator-owned [module configuration](../README.md#install-a-single-update).
Use the same absolute `STREAMING_MODULES` path and service account for the
CLI and host.

```sh
streaming-host modules check host.management.console
streaming-host modules update host.management.console
streaming-host modules status host.management.console
# To return to the previous release or the bundled console:
streaming-host modules rollback host.management.console
```

Restart the management listener to activate the selection, then reload open
browser tabs. The listener retains a single verified package in memory.
Missing assets return 404. A verification failure at startup logs a warning
and selects the complete bundled console. Use rollback if a correctly signed
build has a functional problem.

## Test

On Linux, run the integration test with regular host and state broker binaries,
Bubblewrap, Python 3 and OpenSSL. The optional last argument checks the real
web build. The test creates a temporary publisher and uses a private network
and an isolated protected-state broker.

```sh
python3 -B modules/web-console/test-host.py /path/to/streaming-host-module-state /path/to/streaming-host --dist /path/to/web/dist
```
