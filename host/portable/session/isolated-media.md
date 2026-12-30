# Observe selected media in an isolated worker

An existing [portable v1 library](../include/streaming_portable.h) that exports
`streaming_plugin_v1` or the legacy `vibeshine_plugin_v1` and implements
`observe` can keep its binary if it handles
CPU storage, variable stride and gaps in delivery. Package it with a signed
manifest. The worker loads only this library after isolation. Each activation
starts a fresh process for one source. No observation or native fallback is
enabled by default. Linux and Windows x64 have a CLI path.

## Choose one source per approval

| Config source | User operation on `streaming.worker` v1 | Copy limit | Host buffer slots | Admission budget |
| --- | --- | ---: | ---: | --- |
| `raw_video` | `media.raw_video` | 16 MiB | 1 | One CPU frame per 500 ms |
| `coded_video` | `media.coded_video` | 4 MiB | 2 | 240 access units and 64 MiB per second |
| `opus` | `media.opus` | 64 KiB | 4 | 500 packets and 4 MiB per second |

The worker receives the negotiated [stream description](../../src/session.rs)
and a read-only view of the current copy. Every pointer is local to the worker
and valid only for that callback. Retain your own copy if necessary. Raw frames
contain only active row bytes, preserving plane order, dimensions and pixel
format. The adapter repacks padding even for odd chroma dimensions. Encoded
video retains sequence, timestamp, keyframe and reference invalidation flags.
Opus requires audio enabled and uses timestamp zero when unavailable.

This is a lossy observation channel. The host skips native surfaces, malformed
layouts, oversize samples, missing providers and offers without a free slot.
There is no GPU readback. A hardware-only pipeline may produce **no raw
samples**. A plugin that imports DMA-BUF, D3D11 or Core Video, modifies the
stream, needs every frame or looks up host symbols must change its design.
See [trusted observation](media.md) for the separate native interface.

### Request a smaller CPU frame

For `raw_video`, set `"raw_divisor": 4` in the operator's `stream` object to
copy every fourth element of every fourth row in each plane. Sampling starts
at the top left and preserves chroma pairs. Dimensions round up. The worker
receives packed planes with reduced dimensions. Divisors 2, 4, 8, 16 and 32
limit the result to 262,144 pixels, with the existing byte ceiling. Oversize
samples are skipped. Omitting the field or setting 1 retains full size.

A changed grid needs fresh review of both roles. It still exposes private
image content. This setting never requests a GPU readback or changes capture.

## Install and authorize

From the SDK root build the adapter for the target host.

```sh
cargo build --locked --release --manifest-path host/Cargo.toml \
  -p streaming-portable-session --features media-worker --bin streaming-media-worker
```

Use the host's `streaming-host-module-state` operator. For each of the library
and adapter, run `package-worker IMAGE MANIFEST OUTPUT`, then sign the exact
bytes from `signing-input ID OUTPUT` using the package publisher's Ed25519 key.
Install both signed packages and pin the publisher keys independently. Use
distinct IDs, regular files, absolute operator-controlled paths and images no
larger than 64 MiB each. The adapter requires independent reuse. Support for a
source is explicitly declared in both v2 manifests, for example

```json
{
  "version": 2,
  "drivers": [],
  "privileges": {
    "level": "user",
    "optional": [
      {"interface": "streaming.worker", "major": 1, "operation": "media.coded_video"}
    ]
  }
}
```

Both packages may offer multiple sources as optional. Only the selected one is
available in this review. No other required grant is compatible, including
implicit private storage. There is no file, network, peer, settings or device
broker in the observer process. Use only runtime dependencies available under
the restricted OS baseline.

An example operator configuration for the first new PLAY of a dedicated
server, assuming app 7, follows. The PLAY generation starts at 1 per process.
A new session uses that generation as its session ID. A resume retains the
session ID and receives a new generation, including after failed attempts.
These numbers select a PLAY. They do not identify the paired client. Only
authorize a deployment where the trusted host already restricts which peer
can start that stream.
Linux hosts running as root also supply a non-root
`"worker_account": {"uid": 1002, "gid": 1002}` at the top level. Windows
uses the current account and rejects an explicit worker account.

```json
{
  "version": 1,
  "stream": {"source": "coded_video", "app_id": 7, "session_id": 1, "generation": 1},
  "observer": {
    "id": "org.example.observer",
    "pinned_key": "/opt/media/observer.pem",
    "signature": "/opt/media/observer.sig",
    "executable": "/opt/media/observer.package"
  },
  "adapter": {
    "id": "org.example.media-worker",
    "pinned_key": "/opt/media/adapter.pem",
    "signature": "/opt/media/adapter.sig",
    "executable": "/opt/media/adapter.package"
  }
}
```

1. Run `HOST plugins media-v1 inspect DATABASE CONFIG`. Verify the product,
   account, two signed identities and digests, app, session, generation and
   source in the `observer` and `adapter` reviews. Inspection runs no plugin.
2. For each reviewed role, copy its exact `owner`, `artifact`, `scope` and
   `revision` into a decision JSON file. Add `"action":"approve"` and
   `"optional":[{"interface":"streaming.worker","major":1,"operation":"media.coded_video"}]`
   for this example. For a required source, use an empty optional list.
   Run `streaming-host-module-state decide-permissions DATABASE DECISION.json`
   separately for each role.
3. Inspect again. Pass the returned `one_use_receipt` to
   `HOST serve DATABASE --isolated-media-library CONFIG RECEIPT` before network
   options. Use the same path spelling and untouched configuration. Up to
   four separate registrations are accepted. A missing receipt, changed
   package, denied role or previously consumed revision cannot launch.
4. To withdraw, inspect again and submit a current decision for **either**
   role with `"action":"revoke","optional":[]`. Registration consumes both
   approvals even if no stream matches. Revoke and reapprove both roles for
   another activation. A failed or reopened provider cannot use an old receipt.

## Delivery and verification

The provider makes one bounded copy into a pooled slot without waiting for a
reply. Slots include the in-flight copy. The delivery thread validates both
durable approvals, source eligibility and age before sending. Source readiness
and protocol handshake each have a 3 s gate. Queued samples older than 100 ms
are discarded.
The watchdog terminates a blocked exchange after a 250 ms acknowledgement
budget. Cancellation, revocation and source retirement stop further transfers.
The sender rechecks the live gates between pipe writes of at most 64 KiB.
Data already delivered or in a pending OS write cannot be recalled.

The runtime binds a trusted source marker to each PLAY. Windows also requires
a non-elevated interactive user and an eligible input desktop. A secure desktop
transition or source retirement disables further disclosure for that PLAY.
An embedding host must supply its own trusted marker and eligibility check to
`MediaObserver::with_source`. Missing markers disable copies. The only response
is a sequence and disposition. Errors retire that observer while preserving
the original provider result. Degradation reports are counted and the first
is logged. Plugin-supplied text and sample bytes are excluded from these logs.
A trusted operator must still account for covert timing and status channels.

Run the signed fixture as an ordinary user. Set `CARGO_TARGET_DIR` to a build
directory and use the same target and profile for both commands. The fixture
requires a C compiler, Bubblewrap on Linux or AppContainer support on Windows.

```sh
export CARGO_TARGET_DIR="$PWD/target"
cargo build --locked --release --manifest-path host/Cargo.toml \
  -p streaming-portable-session --features media-worker --bin streaming-media-worker
STREAMING_TEST_MEDIA_WORKER="$CARGO_TARGET_DIR/release/streaming-media-worker" \
  cargo test --locked --release --manifest-path host-plugins/Cargo.toml \
  --test media_copy -- --exact signed_portable_observer --ignored --nocapture
```

On Windows set `$env:STREAMING_TEST_MEDIA_WORKER` to the built
`streaming-media-worker.exe` before the test, including the target triple
directory for explicit `--target` builds. Use `gcc.exe` for GNU or a developer
prompt with `cl.exe` for MSVC.

To check the packaged CLI as well, point `STREAMING_TEST_MEDIA_HOST` and
`STREAMING_TEST_MEDIA_OPERATOR` at the built host and module-state operator.
Set `STREAMING_TEST_MEDIA_PRODUCT` to the embedding host's application ID and
keep `STREAMING_TEST_MEDIA_WORKER` set. Run the same test command with
`--exact signed_media_review_cli`. It uses the host's inspection receipt for
a real isolated observation, then revokes it from a separate operator process.
It starts no server and uses a temporary database.

The [fixture](../../../host-plugins/tests/media_copy.rs) links one newly built C
library for a trusted reference, then signs that same library for the worker.
It verifies scanline markers, exact odd NV12 and packet bytes, flags, failure,
revocation, timeout, queue pressure, source loss and reapproval. Metrics report
host copy count and time, bytes admitted and time from offer to acknowledgement.
They exclude kernel copy counts. The trusted timings cover the direct C callback
alone. This synthetic test does not qualify a live desktop, codec or GPU.
