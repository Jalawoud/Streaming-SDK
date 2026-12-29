# Process selected SDR frames in a User worker

Use this opt-in API when a host has **CPU pixels** and needs a plugin to change them. A [frame plan](../host/examples/frame_plan.rs) is cheaper for a transformation that the owner can apply locally. A [portable observer](../host/portable/session/isolated-media.md) can inspect samples without returning a new frame. All three roles require separate selection.

## Build and verify

From the SDK root on Linux with Bubblewrap or native Windows, run

```sh
python3 -B scripts/test-signed-processor.py --release
```

The test builds the [example worker](../host/examples/cpu_processor.rs), runs it directly on synthetic pixels and then signs and runs those same bytes under supervision. It compares every active pixel, alpha, sequence and timestamp. It also exercises cancellation, missing approval, another source, a changed PLAY, a withheld result and recovery. The direct run is only for this known example. Never use it as a fallback when an installed worker fails.

## Use it in an embedding application

1. Implement `streaming_host_sdk::cpu_processor::Processor` and call `serve`. Declare only the User operation `streaming.worker` v1 `process` in your [signed worker manifest](../host/examples/cpu_processor.manifest.json). The signed role supplies a private pipe without stores, files, peers or device access.
2. The owner verifies the package and selects `interfaces::cpu_processor::Config` with a unique opaque source identifier, application, app, session, PLAY generation, account and dimensions. Use `Source::Desktop` for real pixels. Reserve `Synthetic` for generated fixtures. On Windows desktop capture requires an ordinary interactive user session.
3. Call `Config::review` for a user decision. Show the operator the full role, publisher and selected source. After approval call `open` on a management thread. Pass a fresh live flag and a predicate that checks the selected source remains authorized. Invalidate the flag permanently **before** pause, switch, withdrawal or teardown. Dispose of the processor and request a fresh activation for the new source.
4. Retain the original frame. Call `submit(Arc<CpuFrame>, timeout)` with at most 500 ms and at most one outstanding image. Submitting to a busy processor returns `WouldBlock`. On a processing thread poll `try_take` or use `wait`. Delivery rechecks the durable decision and can perform I/O. Dropping a pending request retires the worker. Skip late output and follow host policy for whether to continue with the original.
5. Check the returned decision and match the frame to the currently active sequence. Trust the host's timing and layout. The worker sees only a per-channel transaction number, sequence, timestamp, dimensions and packed pixels. Each direction sends four bytes per pixel, up to 32 MiB, with no row padding. The output owns a new tightly packed buffer. A worker can change all four channels and see every submitted pixel. The example preserves alpha.

Version 1 accepts BGRA8 and the SDK's default SDR interpretation or explicit full-range sRGB. Hardware surfaces, YUV and HDR require another negotiated path. No GPU handle crosses this channel. Opening the SDK processor does not select a capture target or install a filter in an existing stream.
