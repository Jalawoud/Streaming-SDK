# Process selected SDR frames in a User worker

Use this opt-in API when a host has **CPU pixels** and needs a plugin to change them. A [frame plan](../host/examples/frame_plan.rs) is cheaper for a transformation that the owner can apply locally. A [portable observer](../host/portable/session/isolated-media.md) can inspect samples without returning a new frame. All three roles require separate selection.

## Automatic playback access

A new signed, isolated User processor requesting only the required
`streaming.worker` operation `process` can receive an automatic grant.
The host still verifies the package and records the exact role and source.
Check the returned review status before opening. A new PLAY reuses the
decision for the same publisher, plugin, account, application, source,
resource, access mode and frame format. The processor still verifies
the current session and generation. A signed update within this scope
can keep the grant. Revocation prevents automatic reapproval.
The database retains earlier decisions without a 1,024-record cutoff.

## Build and verify

From the SDK root on Linux with Bubblewrap or native Windows, run

```sh
python3 -B scripts/test-signed-processor.py --release
```

The test builds the [example worker](../host/examples/cpu_processor.rs), runs it directly on synthetic pixels and then signs and runs those same bytes under supervision. It compares every active pixel, alpha, sequence and timestamp. It also exercises cancellation, missing approval, another source, a changed PLAY, a withheld result and recovery. The direct run is only for this known example. Never use it as a fallback when an installed worker fails.

## Use it in an embedding application

1. Implement `streaming_host_sdk::cpu_processor::Processor` and call `serve`. Declare only the User operation `streaming.worker` v1 `process` in your [signed worker manifest](../host/examples/cpu_processor.manifest.json). The signed role supplies a private pipe without stores, files, peers or device access.
2. The owner verifies the package and selects `interfaces::cpu_processor::Config` with a unique opaque source identifier, application, app, session, PLAY generation, account and dimensions. Use `Source::Desktop` for real pixels. Reserve `Synthetic` for generated fixtures. On Windows desktop capture requires an ordinary interactive user session.
3. Choose `Access` explicitly and call `Config::review_for` to register the deployment, then `open_for` with that same role after approval. `Read` lets the worker inspect pixels but discards its returned pixels. `Transform` lets it inspect and return changed pixels. `Write` and `Generate` let it return pixels from a tightly packed, zeroed host buffer; no submitted input pixel reaches the worker. Each role has an independent approval scope. `review` and `open` retain the existing `Transform` behavior. Show the operator the full role, publisher and selected source. Open on a management thread. Pass a fresh live flag and a predicate that checks the selected source remains authorized. Invalidate the flag permanently **before** pause, switch, withdrawal or teardown. Dispose of the processor and request a fresh activation for the new source.
4. Retain the original frame. Call `submit(Arc<CpuFrame>, timeout)` with at most 500 ms and at most one outstanding image. Submitting to a busy processor returns `WouldBlock`. On a processing thread poll `try_take` or use `wait`. Delivery rechecks the durable decision and can perform I/O. Dropping a pending request retires the worker. Skip late output and follow host policy for whether to continue with the original.
5. Check the returned decision and match the frame to the currently active sequence. Trust the host's timing and layout. The worker sees only a per-channel transaction number, sequence, timestamp, dimensions and packed pixels. Each direction sends four bytes per pixel, up to 32 MiB, with no row padding. The output owns a new tightly packed buffer. `Read` returns no image to the host; `Write` and `Generate` receive only zeroed scratch pixels while retaining source sequence and timestamp. `Transform` can see submitted pixels. The example preserves alpha.

For direct encoder integration, call `Processor::attach_desktop` on the selected PLAY's management path with its exact app, session and generation IDs. It rejects synthetic sources, Generate access, expired leases, invalid timeouts and identity mismatches before installing the named hook. The hook only processes matching CPU BGRA frames and continues other frame kinds unchanged. Its wait is bounded by the supplied timeout (at most 500 ms). On failure it leaves the original CPU frame in place. Use `process_current` for the same in-place behavior outside the hook. `generate(sequence, timestamp_ns, timeout)` is the separate no-input path and is available only with Generate access.

Version 1 accepts BGRA8 and the SDK's default SDR interpretation or explicit full-range sRGB. Hardware surfaces, YUV and HDR require another negotiated path. No GPU handle crosses this channel. Opening the SDK processor does not select a capture target or install a filter in an existing stream.

## Select a desktop filter at PLAY

In a trusted host environment set `STREAMING_CPU_PROCESSORS` to one or more operator JSON paths, separated by the platform path separator. The host appends filters in that order. For example, replace the sample fingerprint with the paired client's lowercase certificate hash.

```json
{
  "package":{"id":"example.invert","executable":"worker","signature":"worker.sig","pinned_key":"plugin.pem"},
  "selection":{"client":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    "seat":"primary","app_id":42,"format":{"width":1280,"height":720},
    "access":"transform","timeout_ms":8}
}
```

Choose `read`, `write` or `transform`. Generate is a separate source operation. A privileged Linux service must also supply a non-root `selection.account`. A matching session uses the existing signed local processor approval, including its automatic grant policy for isolated User process-only packages. Denial and revocation persist. A different client, channel, role, app or layout is a different scope. Pause and replacement retire the source. Resume opens a fresh worker. Up to eight filters may be configured, 1–100 ms each and 200 ms total. The encoder owner waits for each selected filter in order. Set a total budget appropriate for the frame rate.

Only negotiated CPU BGRA8 desktop pictures are eligible. Linux normally supplies DMA-BUF and Windows may select D3D11. A filter never forces fallback or GPU readback. Incompatible input or a failed filter emits a warning and preserves the image for subsequent hooks. Input-only handshake pictures are excluded. This path does not convey source selection or driver privileges.
