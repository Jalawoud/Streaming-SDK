# Embedded client utilities under User isolation

The default `run.py` driver builds a test executable and a trusted ABI owner from one locked
checkout. It runs the executable directly in an empty temporary working
directory, then sends the **same executable bytes** to the SDK's User sandbox.
The owner requires a confirmed activation with no operations, checks both
results independently, compares them and waits for successful retirement.
This fixture has no production activation path.

- The worker accepts one role byte, C, P or H, in a fresh process for each role.
  Its input vectors and synthetic tables are part of the binary.
  Only bounded JSON results leave the process.
- The C test uses static descriptors and the existing headless pacing
  callback sample. The receiver sees synthetic RTP datagrams in cleartext.
  No object addresses, device handles, OS input or actual clipboard contents
  are transferred.
- The signed collection is bundled offline. The owner checks the artifact
  digest and every 8-bit and 10-bit output. Southpaw is packaged for Windows.
  Linux verifies the refusal and tests a separate explicit face permutation.
  Both systems open a [local offline snapshot](../../repository.md#offline-snapshot)
  for an independent signed face table. The C ABI map and Rust parser
  match for all 16 masks. The owner computes the outputs independently.
  Altered data, wrong signatures, manager access and reuse after release
  are rejected. A separate approved luma snapshot matches both bit depths.
  The Windows-only manifest remains ineligible on Linux.
  Neither mode creates a profile or installs a package.
- Public constants are compared against the owner's build and the target's
  inventory. The optional FFmpeg update descriptor is available only in
  qualifying Linux builds. The [local client model](#client-model-through-the-c-abi)
  verifies `runtime.version` and `streaming_client_runtime::RUNTIME_VERSION`
  against the checkout's package version. The trusted full-profile case
  and the separately approved
  [Linux CPU encoder](#linux-software-encoder-with-full-client-controls)
  verify the C ABI version.
- Linux includes `host-values` and `host-managers` by default. Windows uses
  `host-protocol-values` and `host-api` to keep native display, clipboard,
  input device and encoder providers out of the executable. This retains
  the host keyboard, Apollo and remote session checks. It omits the host
  manager, virtual screen and native provider descriptors. Pass
  `--protocol-values` to run this smaller profile on Linux too. Use the
  same switch on replay of the smaller Linux build.
- The two keyboard lookups see their own bundled fallback. The owner provides
  no module store, file or network grant. The paste tests evaluate a UTF-8
  predicate. The transport tests run without sockets.
- The worker compares the 13 read-only `libraries` operations against
  Apollo and remote-session Rust helpers. It checks a fractional refresh
  rate, fixed permission masks, schema defaults, public tile data and
  remote control names. The metadata endpoint refuses caller credentials,
  dispatch and Steam access. No live catalog is opened.
- The P role uses synthetic host protocol declarations. It checks discovery
  and aliases, rule evaluation, all 16 hook names and stages, route matching,
  request bodies, byte ranges, negotiated controls and two wrapping datagram
  observations. It installs no route and sends no datagrams. Rules here
  describe local decisions and convey no real device or launch authority.
- The same role verifies C ABI version 1 and all six result codes. The C
  caller checks borrowed bytes, balanced retain and release, reentry refusal
  and successful reuse after a peer reports a handled panic. This test
  does not unwind across the C interface.
- The H role validates synthetic console and seat package bytes, compares
  the complete reporting registry, and checks two private admission IDs
  without a running session. It previews four policy rules at three
  declared access levels. It issues no activation, examines no device
  and stages no helper.

The client, protocol and host status lines report `end_to_end_ms` separately.
The direct time includes process launch, all checks in the utility, reply
and exit. The User time also includes
the owner loading the image, activation, sandbox setup and retirement.
Building, checking the owner output and computing file hashes are outside
both intervals. These are whole synthetic runs and do not measure steady
state plugin latency.

## Reproduce

Use Python 3.11 or newer, a C11 compiler, Rust and a **static** OpenSSL build
for the target. The client plugin crate uses OpenSSL to authenticate its
offline collection. Keep the libraries in the build environment. Do not
mount shared libraries into a worker. Prepare locked dependencies from the
SDK root if the local Cargo cache is empty.

```sh
cargo fetch --locked --manifest-path abi/Cargo.toml
cargo fetch --locked --manifest-path abi/bindings/rust/Cargo.toml
```

On Linux, Bubblewrap must support the SDK's ordinary User isolation policy.
For Debian-style static library locations, use the following command.

```sh
OPENSSL_STATIC=1 OPENSSL_INCLUDE_DIR=/usr/include \
OPENSSL_LIB_DIR="/usr/lib/$(gcc -print-multiarch)" \
python3 -B abi/tests/isolated_client/run.py --target-dir abi/target/client-utility \
    --evidence abi/target/client-utility/checks.tsv
```

Other layouts can supply absolute `OPENSSL_INCLUDE_DIR` and
`OPENSSL_LIB_DIR` paths. This includes a private OpenSSL source build with
headers under `include` and the two static archives beside it. The OpenSSL
version and target must match. No system installation is required.

On Windows use the x86_64-pc-windows-gnu Rust toolchain, MSYS2 UCRT64
`gcc.exe` and `objdump.exe` on PATH and a compatible OpenSSL build with
static archives. A standard static OpenSSL build may still import USER32
for reporting fatal errors. A worker with no desktop can fail to initialize
before sending its first reply. Use the upstream OneCore option when
building OpenSSL for this test. The verified inputs for the native GNU
build were the `openssl` directory from the upstream crates.io package
`openssl-src-400.1.1+4.1.1.crate` and the existing UCRT64 toolchain.
With that source archive in a fresh build directory, run the following
from an MSYS2 UCRT64 shell with Perl and GNU make. Keep compiler tools
and build paths separate from the installed applications.

```sh
set -eu
pkg='openssl-src-400.1.1+4.1.1'
echo "3d7dbf75536463b8819db223632b7feac23407bdb4297487b19973883726e4de  $pkg.crate" | sha256sum -c -
tar -xzf "$pkg.crate" "$pkg/openssl"
cd "$pkg/openssl"
perl ./Configure mingw64 no-shared no-module no-tests no-apps -DOPENSSL_SYS_WIN_CORE
make -j2 build_libs
test -s libcrypto.a && test -s libssl.a
cygpath -aw .
```

No install step is required. Pass the printed directory as
`$env:OPENSSL_ROOT_DIR` in a dedicated PowerShell process. Return to
the SDK root. The driver checks common external runtime imports before
launch. It stages no DLLs.

```powershell
$env:OPENSSL_STATIC = '1'
$env:OPENSSL_DIR = $env:OPENSSL_ROOT_DIR
$env:OPENSSL_LIB_DIR = $env:OPENSSL_ROOT_DIR
$env:OPENSSL_INCLUDE_DIR = Join-Path $env:OPENSSL_ROOT_DIR 'include'
$env:CARGO_PROFILE_DEV_OPT_LEVEL = '1'
python -B abi/tests/isolated_client/run.py --target-dir abi/target/client-utility --evidence abi/target/client-utility/checks.tsv
```

Use `--build-only` to separate the build from execution. Replay with
`--worker PATH --owner PATH` in place of `--target-dir`. Use the emitted
`client-worker` executable and the corresponding shared ABI library
under the target's debug directory. Run from the same SDK revision as the
binaries. The evidence writer records source anchors only after both modes,
all fixed checks, activation and retirement succeed.

## Host module values with no manager

Use this separate executable on Linux and Windows to check public Rust
projections with no device or GPU grants. It builds the trusted owner
with `host-api,host-values` and links selected Rust modules directly into
the worker. It needs neither plugin manager nor an OpenSSL build. Use the
same Rust, Python and platform tools as above, including Bubblewrap and
`readelf` on Linux and UCRT64 `gcc.exe` and `objdump.exe` on Windows. Use a different
target directory from the embedded client test because the two owners
have different ABI features.

```text
python -B abi/tests/isolated_client/module_values.py --target-dir abi/target/module-values --evidence abi/target/module-values/checks.tsv
```

The worker verifies mouse, pen, keyboard and controller records entirely
in memory. It reads two bundled display schemas and checks AV1 framing.
Linux additionally checks individual output events and supported DMA-BUF
scaling dimensions. The Windows test checks local Win32 record types and
mouse coordinates. It rejects a worker that still imports common desktop
or graphics DLLs before launch. The test never submits input, opens a
device, changes a display, imports a buffer or starts an encoder. Results
cover Rust helpers. C provider endpoints have separate gates.

The Windows module and contract tests enable link-time optimization for
the Cargo dependencies and final Rust executable. This lets the compiler
discard unused provider code before the import check. The Windows module test
also builds without optional FFmpeg headers. Always use separate output
directories for concurrent runs. Two feature combinations in one target
directory can replace the exported ABI library during the final link.

## Host provider metadata

This companion builds `host-managers,host-values` as the trusted owner.
The separate worker imports the Rust values and log parser directly
without calling a manager or provider. Both builds use link-time
optimization and omit optional FFmpeg bindings. The owner compares
17 compiled constants against `bridge.constants` and ten log-level
inputs against `logs.parse_log_level`. Seven inputs parse and three
return the invalid-level error. The C log endpoint runs in the owner only.

```text
python -B abi/tests/isolated_client/provider_values.py --target-dir abi/target/provider-values --evidence abi/target/provider-values/checks.tsv
```

Windows checks the VHF update descriptor and AMF identifier. Linux
checks the PyroWave HDR preparation name and observer configuration
limit. Both check a USB descriptor digest, clipboard names, parser and
release limits and update descriptors without opening a device, reading
the clipboard or contacting an update server.

## Log level parser through the C ABI

The standalone `host-log-values` worker uses the same severity parser as
the host manager. The supervisor is a separate `host-api` build. Neither
the manager nor its storage dependency is needed by the worker.

```text
python -B abi/tests/isolated_client/log_values.py --target-dir abi/target/log-values --evidence abi/target/log-values/checks.tsv
```

Both runs must resolve seven thresholds, refuse three invalid inputs,
reject owner and storage settings, retain no callback and reject the 18
other operations and service exports. In particular, this test exercises
the C method inside the worker. The provider metadata test above calls the
Rust parser in the worker and the C method in the supervisor.

## Local host ABI conversions

`host-api,host-values` enables supplied-value calls on `output`, `devices`,
`display` and `codecs`. Build and compare the same worker directly and with
the standard User sandbox on Linux or Windows.

```text
python -B abi/tests/isolated_client/projection_worker.py --target-dir abi/target/projection-worker --evidence abi/target/projection-worker/checks.tsv
```

Run with the Rust and Python prerequisites above, plus GNU `readelf` on
Linux or UCRT64 `objdump.exe` on Windows. This build uses link-time
optimization and skips optional FFmpeg and EGL headers. It has no player or
manager dependencies and needs no special OpenSSL build. The script checks
imports before starting either run. There are no extra operations in the
User grant.

Both runs compare mouse and wheel records, tilt and phase, gamepad updates,
controller profiles, sensor validation, descriptor digest, two settings
schemas and AV1 framing. Linux also checks five DMA-BUF size pairs. Windows
checks that this Linux-only operation returns `STREAMING_UNSUPPORTED`.
The test validates 18 methods on Linux and 17 on Windows. Four independent
allowlists check every `bridge.catalog` row. Each of the 91 omitted calls
and exports must return `STREAMING_UNSUPPORTED`. Native settings must fail
at open. The optional callback is released before open returns.

## Full Linux host module ABI control

This companion case reaches 18 read-only or value conversion operations
through the embedded C ABI under `host-modules`. Keep its target separate.
Only this Cargo subprocess sets `LIBAVCODEC_NO_PKG_CONFIG=1` and
`EGL_NO_PKG_CONFIG=1` to use the supported build without optional FFmpeg
or EGL development libraries. The resulting warning about unavailable
FFmpeg headers is expected. Building requires GNU `readelf`. The driver
checks that only the C, C++, math and compiler runtimes and loader are
needed. No host graphics or multimedia libraries enter the sandbox.

```text
python3 -B abi/tests/isolated_client/projection_values.py --target-dir abi/target/projection-values --evidence abi/target/projection-values/checks.tsv
```

Both runs compare the bundled and default mouse converters, decode
synthetic gamepad and pointer updates, check a USB descriptor digest and
validate two schemas, AV1 units and scaling dimensions. None of these
requests selects a provider. This case covers no device delivery, driver
operation, active capture or accelerated encoding. The full Windows
provider build depends on desktop APIs and is outside this Linux test.

## Application and synthetic desktop contracts

This test uses the same platform tools as the module test and omits
the playback runtime. Linux builds `host-managers,client-api` to check
the log-level parser too. Windows builds `host-api,client-api`. The
Windows manager imports display configuration APIs even after link-time
optimization, so the two log parser checks are absent from that worker
and its evidence. Neither worker opens a manager, database, log store
or application installation.

```text
python -B abi/tests/isolated_client/contract_values.py --target-dir abi/target/contract-values --evidence abi/target/contract-values/checks.tsv
```

The host and client SDKs resolve an identical registered route. A local
callback supplies one accepted key and two invalid keys. It never launches
an application. The desktop test qualifies two in-memory RGBA frames and
checks their sequence, bytes and custom enqueue callback. Its test encoder
emits a fixed record carrying the sequence number. It does not implement
a video codec or open an actual capture source.

## Playback value helpers

### Client model through the C ABI

This worker links the ABI with `--no-default-features --features client-values`.
Its supervisor is built separately with `host-api`. Only the grant reader
from the host Rust SDK is needed by the worker. Keep the standard library
import checks in place and run from the SDK root.

```text
python -B abi/tests/isolated_client/client_values.py --target-dir abi/target/client-values --evidence abi/target/client-values/checks.tsv
```

The direct and User runs both check the linked domains, the exact filtered
`client` catalog, 39 unavailable operations and exports and the absence of
retained callbacks. The mode and presentation cases include rejected inputs.
Seven synthetic snapshots cover launch, resume and paired resume decisions
and four refusals. The client, viewer and filtered public constant queries
must all return the version declared by `runtime/Cargo.toml`.
The model uses the same player sources for these decisions. It cannot
authenticate a snapshot, probe a host or start a stream. The separate
[full playback check](#linux-software-encoder-with-full-client-controls)
uses a real local server response.

### Rust model

On Linux and Windows the [standalone model](../../../runtime/src/model.rs)
compiles the player's own mode and snapshot files into a worker with the
`host-api` test harness. It uses the same import checks as the other
workers. No playback dependencies are required.

```text
python -B abi/tests/isolated_client/runtime_model.py --target-dir abi/target/runtime-model --evidence abi/target/runtime-model/checks.tsv
```

This checks 11 operations. The shared assertions cover mode bounds,
pixel counts, decoder preferences, presentation and latency flags, idle
checks and proposed actions for synthetic session snapshots. No player,
window, storage directory, pairing or connection is created. The test
compares the exact outputs and reports `model_sha256` for both runs.

### Full playback crate on Linux

Build the `client,host-api` profile using the [full player's native build
prerequisites](../../../runtime/README.md) and its locked dependencies.
Use a dedicated target directory and the standard codec build with
`STREAMING_PYRO_LIB_DIR` empty. The executable links the playback crate
with whole-program optimization. The trusted owner retains its native
dependencies. The worker must pass the same minimal import check as the
other value workers before either run.

```text
cargo fetch --locked --manifest-path runtime/Cargo.toml
python3 -B abi/tests/isolated_client/runtime_values.py --target-dir abi/target/runtime-values --evidence abi/target/runtime-values/checks.tsv
```

This repeats the same checks through the actual playback crate. Compare
its `model_sha256` with the standalone result. The additional version
check compares the crate's version to its Cargo manifest. On Windows GNU,
the full crate retains desktop and media imports after optimization.
The import check rejects that worker. The Rust-only model test omits
the version. The separate `client-values` worker checks the source package
version and all three C ABI queries on both platforms.

The full `client` ABI also links the player, including SDL, graphics and
codec runtimes. Even a full Linux build calling only `viewer.runtime.version`
retained those imports.
The separate trusted case below checks that C ABI, including version,
mode, presentation and session decisions from a disposable loopback probe.
It does not give the worker a player, module paths or a network grant.

All standalone value tests accept `--build-only` and the replay form
`--owner PATH --worker PATH`. Use the owner built in that test's target
directory. Matching the exact profile matters even for a static worker.

## Linux software encoder with full client controls

This optional test exercises the full client ABI inside an actual software
encoder worker. It requires one explicit User grant,
`streaming.worker/1 encoder`, and an [encoder resource](../../sandbox.md#linux-device-and-media-grants)
with an empty render node and exact installed library names. The regular
utility worker continues to require an empty grant list. There is no
device, encoded-frame channel, file broker, desktop, host network, account
or capture permission. No production launcher or package defaults change.

Use a standard-codec Linux player build with FFmpeg's software FFV1 codec,
Opus development files and Bubblewrap. After fetching the locked runtime,
ABI and Rust bindings dependencies, build the test separately.

```sh
python3 -B abi/tests/isolated_client/software_media.py --target-dir abi/target/software-media
```

Review the printed image hash and additional direct imports. For the
second invocation set `IMAGE` to the approved SHA-256 and `LIBS` to the
approved comma-separated SONAMEs. On SDL2-compat systems, explicitly append
`,libSDL3.so.0` for its dynamic load. Only the fixed media library families
in the test are accepted. The SDK resolves their transitive dependencies
from its normal system library directories. Do not supply an untrusted
owner or image. The control executes the reviewed test code directly.

```sh
python3 -B abi/tests/isolated_client/software_media.py \
  --owner abi/target/software-media/debug/libstreaming_abi.so \
  --worker abi/target/software-media/software-media \
  --approve-image "$IMAGE" --approve-libraries "$LIBS" \
  --evidence abi/target/software-media/checks.tsv
```

The owner first checks that a missing grant stops launch before image
loading. It compares the identical approved image directly and under the
SDK supervisor. Each gets its own private network namespace for one
synthetic loopback `serverinfo` request. A proposed app launch is never
executed. The client and viewer versions must match the runtime manifest.
The client supplies the 320×256 mode for a CPU-only FFV1 test, and the
worker checks every decoded YUV byte, plus 480 Opus samples from synthetic
impulses. Only bounded results, packet lengths and CRCs leave the worker.
The test also checks invalid mode, latency and resume decisions. It does
not qualify live streaming, the transport encoder channel or hardware.

The Windows launcher has no installed encoder library selector. Its
dedicated CPU channel provides pipes and cannot stage the full player's
desktop and codec DLLs. The model and separate trusted control cover the
headless Windows environment.

## Separate trusted player control

To test the full SDK build in a fresh process on Linux or Windows, supply an ABI
library compiled with `client,client-managers` and its usual native
dependencies.

```sh
python3 -B abi/tests/isolated_client/full_profile.py --owner /path/to/libstreaming_abi.so
```

On Windows pass the full ABI DLL to `--owner` and repeat `--dll-dir`
for its reviewed dependency directories, as in the native ABI peer suite.
The control redirects profile and temporary directories to a disposable
root and selects SDL's dummy audio and video drivers.

The command compares `runtime/Cargo.toml` with the bridge, viewer and
client version replies. It verifies the signed Southpaw package from
explicit temporary files, checks all 16 face-button combinations and
releases the map. This manual path is distinct from managed Windows
eligibility. A disposable loopback advertisement checks session action
selection. The control never requests pairing, app launch or playback.
These results describe trusted full-profile calls only.

For a separate trusted host comparison, append `--catalog-only` and use
an ABI built with `host-modules`. This checks the catalog schema and
identity, special-ID and reserved-title predicates through `libraries`.
It opens no server, player, Steam root or operator profile.
