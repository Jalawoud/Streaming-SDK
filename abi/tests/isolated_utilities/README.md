# Isolated SDK utility checks

Run these checks from the SDK root with an ordinary account, Rust 2024,
Python 3.10 or newer, OpenSSL with Ed25519 support and the locked Cargo
dependencies cached locally. Use a dedicated build directory. Linux needs
Bubblewrap and permission to create user namespaces. Windows needs a native
Python process and support for AppContainer profiles. Keep Python assertions
enabled. The suite fails if isolation or any expected reply is unavailable.

Linux

```sh
python3 -B abi/tests/isolated_utilities/run.py --target-dir target/utility-check
```

Windows PowerShell with a GNU Rust toolchain and UCRT64 in PATH

```powershell
$env:CARGO_BUILD_TARGET = 'x86_64-pc-windows-gnu'
$env:CARGO_PROFILE_DEV_OPT_LEVEL = '1'
python.exe -B abi/tests/isolated_utilities/run.py --target-dir target/utility-check
```

The Windows build uses optimized dependencies to reduce the worker image
size and AppContainer startup time. The signed encoder uses the normal
host deadline. An oversized debug image can exceed that budget.

The full Windows run also checks that attempts to select Linux media
resources or use the raw encoder and DMA-BUF processor operations fail.
Run just those host controls with
`python.exe -B abi/tests/isolated_utilities/windows_media.py --owner PATH_TO_ABI_LIBRARY`.
The separate signed CPU encoder uses the supported broker route.

`--case` selects a named test and can be repeated. Use `--signed-role encoder`,
`--signed-role observer` or `--signed-role services` to isolate one signed
deployment. To reuse a particular build, replace `--target-dir DIR` with
`--owner PATH_TO_ABI_LIBRARY --worker PATH_TO_UTILITY_WORKER`. Use only this
fixture's own binaries. The direct control intentionally executes the
supplied worker without sandbox restrictions.

## What each result proves

The launcher builds a Rust consumer with the embedded `host-api` profile and
an owner library with `host-managers`. It prints both SHA-256 digests and
rechecks the worker file after each test. A `trusted` line records a direct
child result. A `user ... equal` line requires the same result, a confirmed
User sandbox and successful worker retirement. Each process has its own
SDK state. Only the owner selects resources, grants, callers and packages.

* `local`, `requests` and `constants` check private session, protocol,
  service, catalog and byte-vector results. Examples include a reversed
  binary response, a preparation-only service, rejection after its callback
  and an isolated local store. These operations confer no host authority.
  The constants case also checks typed Rust values, controller transforms,
  RTSP reply limits and, on Linux, RGB16 calibration and DRM PQ metadata.
  It checks opposite decisions for private storage, driver and encoder names,
  optional startup handoff, route templates, titles, schemas, edits and state
  batches. Three distinct reordered packets plus a retransmission must yield
  one complete frame and exactly one delivery of the receiver report.
  The owner compares the results in both execution modes.
* `portable` attaches a private portable ABI instance inside the child.
  It checks preparation, an application event, a two-plane NV12 view and
  view expiry. Wrong-version requests never reach the callback. The
  selected version reports an explained refusal, then returns reversed
  bytes and a separate audit ID. The callback trace ends with one close.
  The fixture shares no application handle or media provider with its
  caller. The only pixels it sees are its own synthetic test bytes.
* The plans case publishes four processing callbacks. A private owner checks
  the exact stereo levels, slot mask, stick threshold, motor and haptics limits,
  pointer scaling and launch hints. It uses a synthetic stream and starts
  no application. The registered callbacks are separate from the similarly
  named local validation methods.
* `publications`, `observer` and `rust_peer` exercise framed transport.
  The Rust client and provider run separately. The test owner checks one
  exact request and reply as it forwards them. The client protocol assembles
  two body fragments before calling the action handler once. A session
  listener checks the order of preparation, end and cleanup. The observer
  rejects an unauthorized caller and verifies the before and after metadata.
  The full run also checks the error envelope. A missing observation grant
  prevents launch before the host supplies the worker image. A legacy
  observer reports `ProviderFailed` for the wrong caller. Opting into typed
  errors preserves `Denied` and allows later valid events. Run those controls
  separately with `observer_errors.py --owner ABI_LIBRARY --worker UTILITY_WORKER`.
* `host_media` runs a private media pipeline. It checks synthetic Opus,
  coded video and CPU image bytes, rejects a bad flag and a truncated plane,
  observes the ordering of media callbacks and refuses work after the stream
  ends. `metadata` supplies capture and encoding notices through the typed
  Rust worker API. It only produces a region hint for a matching generation
  and dimensions that contain the requested region.
* `broker` and `packages` use trusted management wrappers and a bounded test
  relay to reach a separate calculator and consumer. Only the granted method
  appears in discovery. A typed hook adds 32 to 10. A one-event topic exposes
  a missed event and then an empty cursor. `extensions` forwards selected
  synthetic values through a test adapter. Capture supplies metadata only.
  The owner retains the temporary Linux descriptor or Windows CPU buffer.
  The callbacks exercise input,
  feedback, audio and synthetic encoded bytes across application generations.
  These relays are tests of SDK composition. They do not export management
  APIs to deployed plugins.
* `encoder` on Linux exercises a CPU publisher directly and through a reviewed
  private media channel. Protocol 1.6 carries a region hint into a synthetic
  keyframe. The output ends in `04 0c`, derived from the hint and a synthetic
  HDR control. A delayed poll changes output readiness. Independent shutdown
  and cleanup attempts retire their workers. The separate
  [publication vectors](../peers/publication_cases.py) cover 1.5 compatibility.
* `signed` tests the production package selector and worker transports on both
  systems. A fresh key signs four test roles in a temporary directory. No
  installed trust roots or profiles are used. Separate User approvals cover
  a calculator, a consumer with optional grants, a metadata observer and a
  CPU encoder. The owner checks refusal before approval, an authenticated
  observer diagnostic, sequence 71 with the region marker, score 99 while
  live, removal after retirement, a PLAY-bound reply of 79 and denial after
  revocation. The final `user signed graph` line requires all four roles.
* See [layers and delayed calls](layers.md) for same-binary layer comparisons,
  the scoped SDK Admin test and its denied operations.

The fixtures need no content from the desktop or a paired device. Hardware
capture, physical controller effects and stock application selection require
separate qualification.

## Portable CPU samples and paired client extension

This additional check requires a C11 compiler and the locked dependencies
of `host/portable/session`. Use the same Windows target settings as above
with `python.exe` and GCC from UCRT64. For the MSVC target run from the
matching developer command prompt. The MSVC build needs `cl.exe` on PATH.

```sh
python3 -B abi/tests/isolated_utilities/media_samples.py --target-dir target/utility-check
```

The same executable first runs a grant-free check of the portable C header
against the Rust SDK. It verifies the ABI version, transfer limit, ten
status messages and an unknown status, five dispositions and four codec
IDs. It rejects the invalid codec sentinel.

The worker links a C observer and uses the SDK media-copy decoder. A User
worker without a raw video grant refuses the stream. The test owner then
grants only `media.raw_video` and sends synthetic 3×3 CPU images in all
eleven pixel formats. The observer checks plane layout, each active byte,
timestamps and sequence numbers. The owner verifies all four receipt
values including the terminal failure. A separate paired test route
created with Rust `client::extend` replies `idle` and `playing` according to
the supplied connection state. Direct and isolated checks run identical
worker bytes. This is a test of the approved private transport and embedded
observer. Signed installation and source selection have separate tests in
[`host-plugins`](../../../host-plugins/tests/media_copy.rs).

## Optional Linux i915 transport

This additional case needs a C compiler, pkg-config, libdrm headers and an
accessible Intel i915 render node. Select the intended render node explicitly.
For example, if the verified i915 device is renderD129, run the following.

```sh
python3 -B abi/tests/isolated_utilities/i915.py --target-dir target/utility-check --node /dev/dri/renderD129
```

The owner allocates fresh 64×64 linear objects and closes the render node
before sending each synthetic image. The dedicated encoder grant carries
one DMA-BUF and its sync_file fence per frame. The worker waits for the
fence, maps the frame for CPU reads and verifies all 16,384 bytes. Sequences
23 and 24 return different markers from their source patterns and the same
sample from a synthetic gamma table. The owner verifies every input byte
afterward. No existing surface is imported. The synthetic encoder performs
no compression and makes no changes to a display or hardware calibration.
