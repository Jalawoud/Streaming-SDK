# Move host plugins to signed workers

For an independent plugin use a signed User package. Install its publisher
pin separately, review the selected execution mode and resources in the
operator-owned graph, then approve the smallest needed set. Each worker has
its own activation. A signature alone grants no access. Do not attempt a
local library load if the sandbox, a worker or an approval is unavailable.

## Choose the narrowest route

| Existing plugin behavior | Isolated route on Linux and Windows x64 | What changes |
| --- | --- | --- |
| Portable `streaming_plugin_v1` session library | [Portable session graph](portable/session/isolated-session.md) | Repackage unchanged native session callbacks and custom byte methods with the signed adapter. No host symbols, private files or management imports. |
| Portable raw video, coded video or Opus observer | [Bounded copies](portable/session/isolated-media.md) | Reuse supported callbacks with a separately approved adapter and source. Borrowed GPU handles and synchronous delivery stay native. |
| Rust session preparation, notifications or application-specific services | [Session worker](examples/session_hooks.rs) and [versioned interfaces](../host-plugins/owner-interfaces.md) | Publish `SessionHooks` or a named interface. Receive typed data and return validated proposals. Keep a missing optional peer independent. |
| Input, feedback, launch, PCM or color adjustment | [Processing worker](examples/session_processing.rs) and [frame plan](examples/frame_plan.rs) | Replace synchronous interception with scoped PLAY plans applied locally. Use [CPU processing](../host-plugins/cpu-processor.md) for approved byte-buffer transforms. |
| Encoder controls or capture and encoded-picture statistics | [Policy worker](examples/encoder_policy.rs) | New signed, separately optional plan and observation grants. No pixels or encoded bytes. |
| Software compression | [Signed x264 example](examples/isolated-x264/README.md) | Implement `streaming.encoder/1` over dedicated private media transport. Rebuild for region hints. Existing compatible minor versions keep their old submissions. |
| Paired client protocol, dialect or extension | [Client workers](client-workers.md) | Use a matching major-2 dispatcher and signed role graph. Device identity, matching, authorization and action timing stay with the host. |

The legacy Linux Virtual Screen metadata observer and Linux DMA-BUF worker
transport remain Linux-specific. Windows software playback needs explicit
eligible CPU capture. No Windows D3D11, protected desktop or GPU device
handles are passed to encoder workers. Other platforms retain their existing
native or embedding APIs. A pointer callback that assumes process-wide
symbols, arbitrary device access or shared memory needs a typed request, a
bounded copy or a trusted implementation.

For Linux plugins that need a device independently of encoding, request
`streaming.worker` v1 `gpu` and have the host bind one reviewed DRM render
node through `WorkerMedia.gpu`. The plugin can use that device directly.
This is broader than receiving a validated frame or returning a draw plan.
Keep this worker separate. It receives no implicit encoder, capture, network
or peer grant. A changed device needs a separate review. Windows refuses
this device binding. See the [signed device checks](../abi/tests/signed_gpu/README.md).

## Plans and reports

Build `cargo build --manifest-path host/Cargo.toml --locked --features worker
--example encoder_policy`. Package the executable with
[its manifest](examples/encoder_policy.manifest.json) under the identity in
[the graph](examples/encoder_policy.json). Adjust the application selectors
and deployment paths. Review with `streaming-host-module-state review-interfaces
DATABASE GRAPH`, approve individual grants and select the absolute graph
through `VIBESHINE_SESSION_HOOKS`. A v3 manifest also enables that package's
own private storage. This example records observations there.

- `encoder_plan` accepts low-latency and intra-refresh suggestions and a
  bounded rectangle per contribution. Up to 16 valid rectangles can apply
  to one picture. QP changes are limited to ±12. Unsupported encoders can
  ignore hints. The software FFmpeg libx264 route and the separate x264
  example use the actual rectangles. For `streaming.encoder/1.6` the
  client attaches validated rectangles to one specific submission.
- `encoder_observe` delivers completed picture metadata.
  `capture_observe` delivers frame, idle or failed capture outcomes with
  a per-source attempt number. Each observer queue has eight slots, limits
  offers to 120 per second and drops stale work after 75 ms. Slow observers
  may miss data. Windows desktop reports require an eligible user and
  Default desktop. A desktop source transition also retires the queued
  reports. Do not infer delivery from a missing or delayed report.
- Grants, application and registration selectors are checked on PLAY.
  Revocation removes leased contributions from future operations. A
  replacement PLAY gets fresh selection. Already emitted output and data
  delivered to the worker cannot be recalled.

## Services and scoped resources

Use versioned broker calls and separately authorized bounded topics in the
[signed graph](../host-plugins/owner-interfaces.md). Keep synchronous requests
off audio, render, input and pacing callbacks. Use optional grants for optional
peers. A revoked publisher's queued event is no longer eligible for delivery.
Publication and reads have independent per-principal limits.

For distinct files, use `files_by_package` with a unique `package` and a
`files` array of existing file declarations per package. The package table replaces
the global `files` array for that package. To share one selected file,
use the global table and approve each intended reader individually. Do not
repeat the same file in different tables. Each bind pins the selected file and
mode. A service or deferred job needs the same operation and pinned scope at
every authorized hop. Missing or ambiguous scope fails closed. Workers cannot
share private state through this mechanism.

File access and sending data are separate decisions. A worker that may read a
file and publish a status can intentionally encode that file in the status.
Do not authorize an arbitrary outgoing channel for confidential work. If a
consumer needs just a yes/no result, compute and constrain it in trusted code.
Never rely on an untrusted publisher to sanitize its own messages.

## Read-only stereo and local gamepad observations

Linux and Windows Rust hosts can opt into two independent signed User
callbacks. Existing plans never grant observations. A plugin that needs only
gain or deadzone settings should keep using a plan. In particular, a desktop
mix can include sounds from **other applications**. The application selector
limits which PLAYs may report it. It does not isolate a process's audio.

| Versioned hook | Required streaming.worker v1 operation | Copied data |
| --- | --- | --- |
| `session.pcm_observe.v1` | `pcm_observe` | Post-effect desktop stereo before Opus, up to 80 pairs of signed 16-bit samples at 48 kHz per fragment, with first frame offset |
| `session.gamepad_observe.v1` | `gamepad_observe` | Translated local state, button or axis after the paired input check, with local slot and per-slot sequence |
| `session.haptics_observe.v1` | `haptics_observe` | Local rumble and negotiated stereo haptics after controller limits. A 5 ms packet uses three 80-frame fragments with a shared sequence and offsets 0, 80 and 160. |

Register `session::worker::add_observer` on the provider router with
`PCM_OBSERVE.method(ID, 1, 0, "samples")`,
`HAPTICS_OBSERVE.method(ID, 1, 0, "feedback")` or
`GAMEPAD_OBSERVE.method(ID, 1, 0, "pad")`. Fulfill the unit response.
Declare the matching signed operation and hook participant. Every provider
and applicable layer needs a reviewed `session_scope` with nonempty
`clients`, `seats` and `applications`. For gamepads include a nonzero
`gamepad_slots` mask. Bit zero names local slot zero. The broker intersects
the graph and endpoint masks. Changing a selector needs a fresh review.
Only private state/settings, these reports, scoped filters and the audio and gamepad plans
can coexist in this observer request. Operators should treat private storage,
diagnostics and the reviewed publisher as sensitive. Do not log samples.

Each kind has its own eight-item queue per PLAY. Offers never wait for
worker IPC. Up to 640 reports per second enter dispatch with a 75 ms maximum
age and the hook's shorter budget. Reports can be dropped at contention,
capacity, expiry or retirement. Group by stream and generation. Order is
local to each queue. No synchronization across devices is implied. The
broker checks the live connection, generation, original approval and slot
before delivery. A lost controller grant retires gamepad observation for
that PLAY. Reapproval cannot revive an old worker. Already delivered copies
cannot be recalled. Windows requires an eligible signed-in ordinary desktop.

These reports omit microphone sources, raw HID, keyboard and pointer
events, device handles and controller presence masks. Only the separately
approved feedback hook can read rumble or haptics. It receives no adaptive
trigger, lightbar or motion-rate commands. An observer cannot replace a block
or event. The Rust callbacks run in Linux and Windows workers. The separate
controller haptics writer has its own lifetime.

### Filtering desktop PCM before Opus

Request `pcm_filter` independently of `pcm_observe` and `audio_plan`.
The host shows that this grant can **read and replace the entire desktop
mix, including audio from other applications**, before channel limits.
It requires a signed User worker, named clients, seats and applications
and the same restrictions on external capabilities as sample reports.

Register participants for `session.pcm_filter.v1` in execution order.
The host runs up to eight approved filters per PLAY in graph order, then
participant order. Each stage receives the preceding complete result.
Set `processing.exclusive_pcm_filter` to `true` for a graph that needs sole
access. The review shows this claim. An exclusive graph may declare only
one filter. If it conflicts with another approved filter on the same PLAY,
or more than eight participants are active, the host skips the chain and
keeps independent audio plans. A worker can exchange stereo channels with
a typed callback.

```rust,ignore
use streaming_host_sdk::session::{processing::PCM_FILTER, worker::add_pcm_filter};

add_pcm_filter(&mut router, PCM_FILTER.method(ID, 1, 0, "exchange"),
    |fragment, _, decision| {
        let output = fragment.samples.iter().map(|&[l, r]| [r, l]).collect();
        decision.fulfill(Ok(Some(output)))
    })?;
```

The callback receives 80 stereo pairs of signed 16-bit samples at 48 kHz
and a frame offset within the PLAY. Return exactly 80 pairs. A missing,
wrong-length or declined fragment discards that stage’s entire replacement.
Use `Ok(None)` to abstain. The host still applies approved channel plans,
then offers a copy to the independently approved observer before Opus.

An active filter adds 10 ms of latency. A desktop source can supply two
5 ms packets in a single read. The host primes the first 10 ms with silence,
then uses the completed replacement or the matching original packet. The
audio thread never waits for IPC. Each endpoint queues at most two 5 ms
requests or one 10 ms request, with one reply slot per request. The host
limits work to 48,000 frames per second with one packet of tolerance, and
shares a 25 ms ceiling across all stages and fragments. Reusing a slot
supersedes any unfinished work for that position. A reopened source gets a fresh reply
channel. A late chain falls back to the matching original packet. Loss of
approval discards pending results that depend on that stage. Other approved
stages may continue on subsequent packets.
A worker has no authority over the sound device, duration, pairing, or codec.

On Linux, build the SDK's `sample_worker` test executable with the `worker`
feature and the `streaming-host-core` library tests. Run
`python3 -B scripts/test-private-pulse.py CORE_TEST SAMPLE_WORKER` with the
two executable paths. This requires Bubblewrap, D-Bus, PipeWire with its
Pulse server, WirePlumber, Pulse command-line tools and libopus. The test
uses a private server without access to sound devices. It decodes 5 and
10 ms Opus packets and checks the channel frequencies on both sides of a
live withdrawal.

### Suppressing controller presses

Use `session::worker::add_plan` with `GAMEPAD_FILTER.method(ID, 1, 0,
"buttons")` and register `session.gamepad_filter.v1`. Request the separate
User operation `gamepad_filter` and the same explicit client, seat, application
and slot selection. Only stream configuration crosses this hook.
Return `None` to abstain or a `GamepadFilter` with a nonzero slot mask and
at least one button selected. In a complete controller report, the host
clears the selected Moonlight `state_buttons` bits. In an individual button
event, bit n of `button_usages` suppresses a press of one-based usage n+1
on HID page 9. Releases, axes, inactive reports and other slots pass through.
The host applies each live mask after verifying the client's controller
grant. Losing that grant retires the mask for the rest of the PLAY. A plugin
cannot inject events, intercept raw devices or suppress unrelated input.

For the device-free tests, build the [test worker](tests/sample_worker.rs)
with `cargo build --locked --manifest-path host/Cargo.toml --features worker
--test sample_worker --message-format=json` from the SDK root. Set
`VIBESHINE_TEST_SAMPLE_WORKER` to the emitted executable path, then run
`cargo test --locked --manifest-path host-runtime/Cargo.toml -p streaming-host-core
--lib -- --ignored --test-threads=1 signed_samples_`. The fixture compares
synthetic values in the worker and stores only counters and match results.
Its intentional exit and timeout cases are for tests only.
