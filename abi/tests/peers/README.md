# Cross-language calls and callbacks

Build the all-feature SDK and run the suite from the `abi` directory on Linux.

```sh
cargo build --locked --all-features
export STREAMING_ABI_LIB_DIR="$PWD/target/debug"
tests/peers/check.sh
```

Select a subset by appending any of `c cpp rust jvm python go csharp apple`.
The JVM group runs Java and Kotlin. The Apple group runs Swift and GNUstep
Objective-C. See the [toolchains](../../README.md#run-conformance-checks-on-linux).
The base suite needs OpenSSL with Ed25519 support for its signed player fixtures.
Use an ordinary user account and a temporary directory that permits execution.

## What the suite checks

Each consumer opens the real endpoints through its public binding. The
[driver](scenarios.py) checks the Linux domain list, every linked contract
byte for byte, and the set of constant names. For each script it compares
callback order, arguments, replies, C statuses and diagnostics. It checks
binary data byte for byte and JSON objects by value. A scoped `hooks.next`
continues through the host. During `portable.prepare` a granted
`portable.invoke` calls the host's `portable.service` and returns its binary
reply before the peer finishes preparation. Independent control handles cancel launches and
playback. The CLI runs in a private child, including interrupt handler setup.
The test sends no signals.

The [client](client_share_cases.py) and [host](host_share_cases.py) service
cases exercise the public share and release methods. They check capability
names, access decisions and transfer of a negotiated session. The seat
updater and protected stores deliberately run without operator authority.
The desktop device registry and VHF service are unavailable on Linux.

For asynchronous services, the [interactive driver](interactive.py) waits
for the consumer to finish each call. It feeds identifiers and receipts from
previous replies back to that endpoint. Only an exact, declared pending
response can trigger a retry. A background callback can arrive on either side
of the acknowledgement. The driver checks callback order and contents
before proceeding. The report counts each terminal result once.

The [worker cases](worker_stdio_cases.py) exercise actual framed worker I/O
with synthetic input. Other scripts cover admission and host policy,
permission denial, cleanup and recovery, file and database operations,
plugin discovery, updates, and handoff to caller-supplied providers. Temporary
signing keys are generated for the [player modules](signed_player_cases.py)
and removed before the consumers run. No installed plugin profile is needed.

Each binding also registers [linked tables and resources](fixture/slots.c).
The host fixture supplies stable C storage without linking an SDK itself.
It covers renderer geometry, a strided source image, repair decisions,
a graph canvas, encoder leases and scheduling callbacks. A [private CPU
fixture](hdr_cases.py) checks both image layouts, completion and retirement.
The test passes synthetic native handles only to fixture owners.

The [portable playback cases](portable_playback_cases.py) cover a linked
factory and transferred table. They also submit in-memory and file-backed
H.264 clips to a software decoder. The filter checks the decoded frames,
and a peer renderer checks the replacement pixels.

The [native providers](../../src/native/) and the SDK are hashed and checked
after each consumer. The host C compiler supplies reference layout sizes.
Scenarios cover single and stacked factories, focused input, controller
feedback, decoder packet maps, filter scheduling, a renderer-free compositor,
audio and data output, negotiation and stream callbacks. Every consumer
delivers [session observations](../../native-observations.md) and completes
binary and JSON proposals. [Pacing](native_pacing.py) checks fixed delay,
graph points, clock offsets, statistics, HUD and drawing callbacks.

## Extended checks

```sh
STREAMING_WORKER_SCENARIO=1 STREAMING_LOOPBACK_SCENARIO=1 \
STREAMING_REPAIR_SCENARIO=1 STREAMING_PEER_REPORT_DIR="$PWD/target/peer-reports" \
tests/peers/check.sh
```

* `STREAMING_WORKER_SCENARIO` requires unprivileged Linux user namespaces,
  bubblewrap and seccomp. It builds the private worker binaries once. Tests
  compare raw and scoped worker traffic, media handoffs, direct attachment,
  approval and revocation, caller identity and failed processor retirement.
  [Signed workers](signed_encoder_cases.py) use temporary keys, manifests
  and decision databases. CPU media fixtures verify exact synthetic bytes.
* `STREAMING_LOOPBACK_SCENARIO` uses ephemeral IPv4 loopback listeners and
  local peers for TCP, UDP, RTSP and [client tests](linux_client.py).
  Temporary pairing state and mutual TLS exercise a denied PIN attempt and
  recovery, browsing and cancellation. A headless stream uses fixture providers.
  A [private HTTPS repository](plugin_repository_cases.py) checks signed
  data-only plugin releases from trust through update and removal.
* `STREAMING_REPAIR_SCENARIO` builds the native repair module and compares
  plans to the [C reference](../repair/reference.c). It needs CMake, SDL2,
  OpenGL development files and the module's build dependencies.

* To test [DMA-BUF processor transfers](processor_gpu_cases.py), set
  `STREAMING_TEST_I915_NODE` to the full path of a writable Intel i915
  render node. This opt-in check needs pkg-config, libdrm development
  files and Linux support for exporting sync files. Each consumer sends
  two new 64×64 XRGB buffers to a Python worker through the SDK. The
  worker checks the two borrowed views and inverts the synthetic bytes
  on the CPU. The test verifies the returned fence, the entire output,
  the unchanged input and retirement. No existing image is imported.
  Combine with `STREAMING_WORKER_SCENARIO=1` for the
  [isolated worker and signed broker](signed_processor_cases.py).

The harness compares the ordered domain, method or dynamic prefix and
`ok` or `error` status across consumers. Set `STREAMING_PEER_REPORT_DIR` to
keep each TSV. An `error` row is an asserted failure. A successful C status
can carry a host denial or an idle outcome. The separate repair comparison,
[shared vectors](../vectors.tsv), [portable plugin](../portable/) and
[HDR checks](../hdr/) are outside these TSVs. Run
[check-bindings.sh](../../tools/check-bindings.sh) to include them all.
Enable all three scenarios there to enforce [operation coverage](../../inventory.md#execution-evidence).
Set `STREAMING_METHOD_REPORT` to a file in an existing writable directory
to keep the summary across methods, dynamic prefixes and service exports.

The fixtures do not demonstrate live capture, physical devices, production
sessions, driver installation or behavior on other operating systems.

## Headless comparison on Windows and Linux

Run [headless.py](headless.py) from the SDK's `abi` directory with native
x86-64 Python 3.11+, GCC, G++, GNU binutils, Rust and OpenSSL with Ed25519.
Use a temporary directory that permits execution and a new output directory.
The examples assume Cargo's default target directory and cached dependencies.
If using a shared target directory, point `--lib-dir` at its build output.

Windows PowerShell with MSYS2 UCRT64 tools on PATH

```powershell
cargo build --offline --locked --all-features --lib --target x86_64-pc-windows-gnu
python.exe -B tests/peers/headless.py --lib-dir target/x86_64-pc-windows-gnu/debug --dll-dir C:\msys64\ucrt64\bin --out windows-peers
```

Keep `streaming_abi.dll` and `libstreaming_abi.dll.a` together. Adjust the
UCRT64 path to the local installation. Repeat `--dll-dir` for other runtime
dependencies. Use native Windows programs for all steps, including Python.

Linux

```sh
cargo build --offline --locked --all-features --lib
python3 -B tests/peers/headless.py --lib-dir target/debug --out linux-peers
```

The runner builds C, C++, Rust and Python peers against one shared ABI
library. It checks native imports and pins the library, signed player modules
and provider fixtures by SHA-256. The peers exchange all 256 byte values,
exercise scripted callbacks and framed standard I/O, and verify local signed
updates, rollback and private database state. The linked repair fixture checks
the schedule and resource identities using inert Windows pointers or a
handle-free Linux Vulkan plan. Physical graphics execution is tested separately.

The [case list](headless_cases.py) omits real devices, live sessions, account
queries and external workers. The [shared vector replay](headless_vectors.py)
requires an explicit review if the vector file changes. Platform-specific
refusals are checked explicitly, including the Windows rejection of a signed
v1 worker without a v2 or v3 declaration. No sandbox or hardware qualification
is implied by these binding results.

`summary.json` records the target, hashes and totals. `reports/` and `details/`
contain matching per-language outcomes and assertion locations. A location in
`vectors.tsv` refers to [the shared vectors](../vectors.tsv). `methods.tsv`
includes every declared method or prefix and separate counts for successful
calls and expected errors. Zero in both columns means untested. A successful
call can report an in-band refusal. Signed setup calls are excluded.

After copying both output directories to one machine, compare them against
the same checkout with [compare_headless.py](compare_headless.py).

```sh
python3 -B tests/peers/compare_headless.py linux-peers windows-peers --out outcomes.tsv
```

The comparison checks contract and test-source hashes, live assertion
locations, vector IDs and every reported count. The output distinguishes
platform-specific coverage from rows exercised on both platforms. Matching
counts alone cannot establish equivalent behavior or worker isolation.

### Check the same .NET consumer on Linux and Windows

The optional [managed replay](check_managed.py) tests the C# binding against
the four local reference reports. It uses the same native SDK file and a
fresh set of synthetic providers. Run the headless comparison first. Build
the managed consumer once from this checkout with the .NET 8 SDK. Use only
this trusted test build. Copy the two DLLs, dependency manifest and runtime
configuration together to the second machine. Both machines need the .NET 8
runtime and the same prerequisites used by the headless test.

```sh
dotnet build tests/peers/Consumer.csproj -c Release --artifacts-path ./target/managed -p:UseAppHost=false -p:DebugType=None -p:DebugSymbols=false
python3 -B tests/peers/check_managed.py --reports linux-peers --managed target/managed/bin/Consumer/release --lib-dir target/debug
```

On Windows use the directory containing those same four files for
`--managed` and supply the library and DLL directories used for the
Windows reference run.

```powershell
python.exe -B tests/peers/check_managed.py --reports windows-peers --managed managed --lib-dir target/x86_64-pc-windows-gnu/debug --dll-dir C:\msys64\ucrt64\bin
```

Compare the four printed managed hashes across machines. The replay requires
every outcome and assertion to agree with that platform's native consumers.
These are binding tests. The managed code runs as a trusted application.
