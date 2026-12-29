# A signed software H.264 encoder

This independent Rust provider and C shim publish `streaming.encoder/1`.
They support even dimensions between 16×16 and 1920×1080, one to 120 fps,
8-bit BT.709 SDR RGBA or BGRA input, and 4:2:0 output. They consume bounded
per-picture quality regions. They decline HDR, native textures, intra refresh,
unsupported colorimetry and formats outside those limits. The provider queues
one packet. It has no capture, file, network or input authority.

## Build and compare

From the SDK root with a C compiler, x264 development files and FFmpeg installed,
run the following Linux commands. Set `worker` to the actual target path if
overridden. `readelf` identifies the exact x264 dependency for the review.

```sh
cargo build --release --locked --manifest-path host/examples/isolated-x264/Cargo.toml
worker="$PWD/host/examples/isolated-x264/target/release/isolated-x264"
readelf -d "$worker" | grep libx264
VIBESHINE_TEST_X264_WORKER="$worker" cargo test --locked \
  --manifest-path host-runtime/Cargo.toml -p streaming-host-core --lib \
  signed_cpu_encoder_matches_same_executable_and_rechecks_approval \
  -- --ignored --test-threads=1 --nocapture
```

On Windows build this example with `x86_64-pc-windows-gnu` and UCRT64.
Set `X264_ROOT` to that prefix. The build uses its `include/x264.h` and
static `lib/libx264.a` and `lib/libwinpthread.a`. Check the worker imports
only available system DLLs. Use the same test with the corresponding
`VIBESHINE_TEST_X264_WORKER` environment variable, or include
`isolated-x264.exe` in Amaterasu's Windows Desktop qualification and request
`-CompareTrustedX264`.

This comparison deliberately runs a **reviewed local build** as a reference
process outside the sandbox. Never supply a downloaded executable to this
test. It compares actual H.264 picture bytes with and without regions and
withdraws approval with work pending. With `VIBESHINE_TEST_EXPORT_KEYFRAMES`
set to an empty directory, retain both keyframes for independent decoding.
The reference argument is never used for production fallback.

## Check startup handoff

The separate [test provider](examples/startup_handoff.rs) requires a probe
and its cleanup in the same process that enumerated the candidate. A fresh
process refuses to open. This makes a successful H.264 comparison evidence
of worker reuse. The normal example remains independent of this test.

From the SDK root, run these Linux commands on a reviewed local build.
Use the actual Cargo target directory if overridden.

```sh
cargo build --locked --manifest-path host/examples/isolated-x264/Cargo.toml --example startup_handoff
export VIBESHINE_TEST_HANDOFF_WORKER="$PWD/host/examples/isolated-x264/target/debug/examples/startup_handoff"
cargo test --locked --manifest-path host-runtime/Cargo.toml -p streaming-host-core \
  --lib signed_cpu_encoder_startup_handoff -- --ignored --test-threads=1 --nocapture
```

On Windows, use the UCRT64 setup above. With `$debug` set to the target's
debug output directory, run these PowerShell commands.

```powershell
cargo build --locked --manifest-path host/examples/isolated-x264/Cargo.toml --example startup_handoff --target x86_64-pc-windows-gnu
$env:VIBESHINE_TEST_HANDOFF_WORKER = Join-Path $debug 'examples\startup_handoff.exe'
cargo test --locked --manifest-path host-runtime/Cargo.toml -p streaming-host-core --target x86_64-pc-windows-gnu --lib signed_cpu_encoder_startup_handoff -- --ignored --test-threads=1 --nocapture
```

The test checks minor version 5 and the `handoff` operation independently.
It verifies one live worker after a successful probe and withdraws approval
before opening. For the negative case, the test provider deliberately reports
failed release after a valid BGRA probe. Its local cleanup marker is set
either way. The host must honor the failed acknowledgement and try a fresh
worker. A mismatched bitrate also requires a fresh worker. These refusals
are expected. The test uses generated CPU frames without a capture source.

## Measure the Linux CPU route

Use only a reviewed local build. Run this test alone in a fresh process with
no other fixture launched by that process. The optional profile feature adds
a direct reference mode and an encoder resource diagnostic. Omit it when
packaging the normal example.

```sh
cargo build --release --locked --manifest-path host/examples/isolated-x264/Cargo.toml --features profile
VIBESHINE_TEST_X264_WORKER="$worker" cargo test --locked --release \
  --manifest-path host-runtime/Cargo.toml -p streaming-host-core --lib \
  signed_cpu_encoder_cost -- --ignored --test-threads=1 --nocapture
```

The two routes encode identical synthetic 1280×720 RGBA8 frames. Each one
must yield the same H.264 bytes and preserve the requested timing. The first
16 pictures warm up the encoder. The next 240 measure elapsed time from
submitting an owned frame through receipt of its coded picture. Frame
generation, recording and startup lie outside that interval. This closed
loop does not model capture, presentation, network pacing or a 60 Hz deadline.

The `CPU_ENCODER_COST` line includes startup, nearest-rank latency percentiles,
per-frame input and total coded bytes. The signed route transports one
3,686,400-byte image and its coded reply per frame. Both routes perform the
same color conversion. This counts payloads, excluding headers and kernel
copy implementation details. CPU times include warm-up. Host memory includes
the harness and reference bytes. Child accounting can omit work behind a PID
namespace. Do not treat the reaped child total as processor time for the
isolated encoder or add it to the worker's own `CPU_ENCODER_SELF` diagnostic.

## Sign and deploy

Use a matching host operator executable, an operator-controlled directory
and a publisher-held Ed25519 key. From the SDK root, with `broker`, `out`,
`worker` and `key` set, package the [User manifest](manifest.json).

```sh
"$broker" package-worker "$worker" host/examples/isolated-x264/manifest.json "$out/worker"
"$broker" signing-input example.cpu "$out/worker" > "$out/encoder.input"
openssl pkeyutl -sign -rawin -inkey "$key" -in "$out/encoder.input" -out "$out/encoder.sig"
openssl pkey -in "$key" -pubout -out "$out/encoder.pem"
```

Install the package, signature and independently verified public key. Configure
`encoder.json` beside them. On Linux replace `libx264.so.165` below with the
single installed name shown by `readelf`. A Linux host running as root must
also select an ordinary `worker_account`. On Windows omit `media` entirely.
The host passes owned CPU bytes over a private pipe. No capture, render or
desktop handles are transferred.

```json
{
  "package": {
    "id": "example.cpu",
    "pinned_key": "encoder.pem",
    "signature": "encoder.sig",
    "executable": "worker"
  },
  "media": {"encoder": {"libraries": ["libx264.so.165"]}}
}
```

1. Review `"$broker" review-encoder DATABASE /absolute/path/encoder.json`.
   Check the exact publisher, package, isolation and approved resources
   before granting `streaming.worker/1 encoder` for **playback**. This authorizes
   receipt of actual video. A diagnostic decision alone is insufficient.
2. Set `VIBESHINE_ENCODER_PROVIDER` to the absolute path and start the matching
   Amaterasu host with that database. A qualified preference is `example.cpu/x264`.
   On Windows the qualified choice is required, in an ordinary interactive
   user session with eligible SDR capture on the Default desktop. A source
   transition retires the lease. No secure desktop or service capture is offered.
3. Inspect the selected backend and active worker count. Revoking approval
   retires the worker. Recovery can select an eligible built-in implementation.
   An explicit backend requirement can prevent recovery. The host never loads
   the rejected package as native code.

For synthetic diagnostics use `vibeshine-core encode-check DATABASE --provider
CONFIG --synthetic` and review the separate diagnostic record. A successful
built-in encode alone cannot establish that the configured worker ran. Check
the actual backend.
