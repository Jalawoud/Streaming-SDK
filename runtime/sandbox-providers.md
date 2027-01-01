# Independent client providers in SDK User workers

For macOS see [sealed media libraries](#sealed-media-libraries-on-macos). Linux and Windows GNU backends isolate independently packaged libraries by default. The application chooses the provider, release, settings and callbacks for the current command. It snapshots up to 64 MiB of the selected image, launches an embedded dispatcher and checks each reply before using it. This path is separate from the stock policy worker. Linked application callbacks still execute in the trusted application. A missing dispatcher, unsupported table, timeout or invalid answer never authorizes a native retry.

An activation, exact image digest, path and selected role identify the channel. Only matching overlay roles in the *same binary* with the same binding suffix can share state across filter, draw, desktop and session-hook callbacks. Treat those roles as one trust unit. Use distinct libraries for private state. Controllers, sessions, data sinks and declarative effect plans have separate workers. A new command, replacement image or supervisor stop invalidates reuse. Reopening after a failure requires a new instance.

### Automatic overlay style

The trusted launcher can identify its active UI using a public binding
such as `core.launcher-ui.example.gamepad`. For a related overlay such as
`core.video-draw.example.chart`, the Linux worker receives this binding in
`STREAMING_LAUNCHER_UI`. A gamepad launcher also sets a legacy style hint
with an empty JSON object. The Windows worker receives a private read-only
`UI/core-plugins/launcher-ui.json` with only the binding ID. Workers never
read the host's launcher directory or the game's launch request. The name
match is for presentation alone and cannot authorize any resources.
An explicit style chosen by the user takes precedence in the provider.

### Local shader files

A GPU grant does not include shader files. Only a dedicated picture
effect whose inventory row reports `drawShaderResources` can receive a
separate, explicit file selection. The trusted Qt launcher records the
binding and SHA-256 of the selected provider, shader resource DLL and any
Linux translation library. A provider update or a changed file requires
a new selection. The viewer checks the bytes it actually stages. Missing,
changed or malformed selections leave the provider's fallback available.

The effect receives `STREAMING_SHADER_PACK` pointing to an immutable copy
of the selected DLL in the private worker image. Its contents are visible to
the entire selected effect, including the paired frame copy. The original
filename, other files and the containing directory remain private. The
trusted viewer never loads the DLL. Linux can also supply a selected ELF
library at `STREAMING_SHADER_TRANSLATOR`, which can run code with the
effect's permissions. The resource DLL is limited to 64 MiB, the optional
translator to 32 MiB. Existing clients of `MOONLIGHT_LOSSLESS_SCALING_DLL`
and `MOONLIGHT_VKD3D_SHADER_PATH` see the same private paths. No Steam
configuration or host environment is mounted. When no translator is
selected, an installed system `libvkd3d-shader.so.1` can supply it on Linux.

### Detecting isolation and pairing a frame copy

Check `STREAMING_OPEN_ISOLATED` in the media open flags instead of inferring
execution mode from a path. Older runtimes can omit this flag. Check draw
acceleration separately. Neither flag conveys a host graphics handle.
For controller menus see [viewer navigation](viewer.md).

On Linux and Windows the client runs an isolated `audio-output/1` in a
dedicated `--isolated-audio-output` worker with one immutable image named
`isolated-audio-output.so` or `isolated-audio-output.dll`. The dispatcher
accepts only playback roles. The virtual SDL sink honors the requested
callback period, including 480 samples at 48 kHz. The trusted broker owns
the actual playback device and handles device periods independently.
The worker receives no recording endpoint, draw GPU, overlay preferences,
or other plugin image. The isolated flag stays set on open.

The broker places a standalone `picture.effect` in a separate channel from
ordinary overlay groups. A matching private frame copy can join that
channel, in either load order. An approved GPU selection uses a dedicated
`--isolated-gpu-effect` worker with a single read-only image named
`isolated-gpu-effect.so` or `isolated-gpu-effect.dll`. Its dispatcher accepts
only `video-draw/1` with an effect callback and `video-filter/1`. A draw
can also paint a layer. A library sharing its draw with a desktop or session
callback keeps the general worker so the callbacks keep their shared state.
Plans never enter the GPU worker. Neither the profile nor the filename
grants a device. The launcher still checks the binding, user grant and
selected adapter. The device can fall back to software and the isolated
flag stays set. Never use the staged name as a capability test.

A single unchained `core.video-filter.<suffix>` in a library named
`core.video-draw.<suffix>` is treated as the frame copy for that picture
effect. Put a standalone filter in its own library. The isolated viewer
prepares the selected effect on a private canvas before decoder selection
and skips the copy if its companion is inactive or declines open. Chains,
declarative plans and independent filters do not use this early open.
A successful open cannot guarantee later presentation or device availability.

### Updating a stock role

An isolated player can stage and roll back a signed native module marked `requires_native_mode`. The staged library stays inactive in isolated execution. For stock policies, publish the matching signed `client-worker/3` image. For example, `client.worker.vrr`, `client.worker.video-repair.fsr3` and `client.worker.input-policy` update the corresponding timing, repair and input policies. Each replacement runs in its own SDK User process. A stock policy update does not replace the viewer's device code. Use a separate provider ID and an explicit binding for an independent implementation.

## Local executable filters

For `video-filter-worker/1`, import one disabled `.worker` image and a matching JSON binding with the trusted plugin manager. The user enables the filter independently of the core sandbox setting. Linux accepts ELF and Windows accepts a console executable with the matching 64-bit architecture. Use a self-contained binary with binary standard streams. Only the selected installation receives the settings, decoded frame and [frame timing](../client/include/frame_timing.h). It runs in a dedicated SDK User worker with no additional grants.

Read a little-endian 32-bit length and that many bytes of JSON containing `contract`, `id`, `settings`, `width`, `height`, `fps`, `format`, `hdr` and `bytes`. Reply with `STFILT01`. Read a 56-byte timing record and exactly `bytes` bytes per frame. Return the same number of pixels in the original layout and flush. Failure or an incomplete reply retires the filter and preserves the input frame. Test the actual player with `python3 -B runtime/tests/test-local-worker.py PATH_TO_PLAYER`. Its [fixed-size C fixture](native/tests/local_worker.c) covers one synthetic format and two settings.

### Combining local filters

The player accepts up to four enabled local filters in ascending installed-ID order. Each has its own checked image, settings, process and deadline. Full-frame filters run in sequence; a failed transfer discards only that stage. Explicit conflicts still apply. A signed luma table or manual post-process still occupies the whole post-process slot. The standalone manager cannot execute local images. Rust consumers matching `Filter::Native` now receive a vector of `local::SelectedFilter` records rather than one `(id, image, config)` tuple.

### Live data for Linux local library filters

A local `video-filter/1` library can export `streaming_filter_data_v1` from
[sampled_overlay.h](../client/include/sampled_overlay.h). The broker reads
`<native-id>.data` under the active profile's plugin directory at startup
and every five seconds. It sends changed, nonempty snapshots up to 128 KiB
before a frame or sample. Only the latest pending snapshot survives a pause.
A deleted, empty or oversized file cancels a pending update. Keep the last
accepted state if the callback rejects the new bytes. The file path and the
profile directory stay with the broker. Executable filter workers use their
existing fixed frame protocol.

Run this check on Linux with a C compiler and a player built from the same
checkout. It takes five polling intervals and starts a new application.

```sh
STREAMING_TEST_LOCAL_PLAYER=/absolute/path/to/streaming-client \
  cargo test --manifest-path runtime/Cargo.toml --lib \
  isolated_native_snapshot_resume_and_rotation -- --ignored --test-threads=1
```

### Sampled overlays on Linux PyroWave

For a Linux local `video-filter/1` library, keep the required `streaming_get_media_v1` or provider entry and ordinary `filter` callback. Optionally export a function from [sampled_overlay.h](../client/include/sampled_overlay.h) using C linkage and `STREAMING_MEDIA_EXPORT`. No manifest or permission changes are needed. The confined loader selects the first available export:

| Export | Input | Output |
| --- | --- | --- |
| `streaming_yuv_overlay_v1` | Original planar Y, Cb, Cr and this picture's PQ/range flags | Rectangle list |
| `streaming_luma_overlay_v2` | Full-resolution 8-bit luma | Rectangle list |
| `streaming_luma_overlay_v1` | Full-resolution 8-bit luma | One ARGB badge |

Only direct Vulkan PyroWave playback with **all** local filters opting in and no other CPU filter uses this path. An executable worker, ordinary filter, planar upload or different renderer retains whole-frame processing. `video-filter-worker/1` and its handshake are unchanged.

The presenter reuses completed GPU slots and requests at most one sample every 60 ms. Each worker receives its own unpainted input, not a previous worker's output. Chroma is copied only if needed. Retain state in the open instance, never pointers. Return the complete layer each time; a zero count clears it. The viewer checks the bounds, 512-rectangle and 1,048,576-pixel limits before compositing in source coordinates. Layers share a bounded atlas of 16×16 tiles. The most recent valid layer persists between samples. A disconnected, invalid or timed-out worker loses its own layer without terminating playback. The viewer does not lend its GPU handles.

To compare retired samples against the CPU decoder on a machine with Vulkan encode and decode, run `TEST_PYRO_SAMPLING=1 sh modules/client/tests/draw-vulkan.sh` from the SDK root. The fixture checks 8/10-bit, 4:2:0/4:4:4, changing PQ/range flags, SDR/HDR overlay pixels and the luma-only path.

## Choosing the interface

| Provider | Supported path and migration |
| --- | --- |
| `host-provider/1`, `session-provider/1` | Existing host calls, private authorization handoff, negotiation, lifecycle and all [stream I/O callbacks](stream-providers.md#stream-io) work on borrowed data. Replace direct socket calls with the optional [approved connected peer](stream-providers.md#one-approved-connection). Files, direct networking and durable credential storage are unavailable. |
| `audio-output/1`, `data-output/1` | PCM, playback clock, and typed record begin/chunk/end including descriptors, 64-bit record lengths and offsets. Use chunks up to 4 MiB, encoding and descriptor up to 64 KiB each. The SDL playback shim accepts callback-based playback on the default output. Capture and provider-selected device names are unavailable. Audio metrics ride on submissions. |
| `desktop-input/1`, `controller-source/1` | Focused input reports, virtual SDL devices and [scoped snapshots](controller-snapshots.md). Audio and desktop providers can propose local 1–250 ms feedback pulses. The viewer checks focus and device ownership before routing. |
| `session-hooks/1` | Prepare, connected context, counters, samples, optional unit bytes, negotiated messages and proposal results. Match `core.session-hooks.example` with `core.client-protocol.example`. Each hook sees its own selected declaration. A missing match confers no transport routes, messages, projected fields or unit bytes. Viewer actions use the [separate viewer contract](viewer.md). |
| Packet `video-decode/1` | Compressed units up to 4 MiB, checked packet maps and canonical planar pictures. Echo exact submitted frame metadata, at most once per unit within the latest 128 pending identities. The isolated packet adapter accepts software decoders only. |
| [Policy-only `video-decode/1`](../client/examples/decoder/README.md) | One approved class mask at startup. Select software, hardware or both from the offer. The viewer owns its linked decoder, device choice, packets, surfaces, verification and permitted recovery. No per-frame policy request. |
| `video-filter/1` | Base and V2 layers, viewport, schedule and extra frames, submission results or idle redraw. The host bounds the picture format, lengths and schedule. |
| `video-render/1` | A [windowless RGBA target](../client/examples/render/README.md) supports pure renderers on either platform. Legacy renderers use a private SDL software window where available. Both accept an optional decoder-output timestamp. The application uploads checked RGBA to its own surface. Native swapchains, HDR surfaces and direct presenter handles are unavailable. |
| `video-source/1` | RGBA8/BGRA8 or a snapshot of a worker-private software graphics texture. A headless worker or an explicit CPU-only open reports `STREAMING_DRAW_PIXELS` and has no graphics device. Return packed pixels only in that mode. The viewer polls a coalescing one-slot producer. Return no image to withdraw the previous one. Direct camera access needs a separate trusted capture source. |
| `video-draw/1` | [Custom shaders and resizing](../client/examples/draw/README.md#custom-upscaling) use a private GL context on Linux or D3D11 device on Windows. Both default to software. A selected library can exchange dedicated textures on a compatible GPU. A [draw plan](../client/include/draw_provider.h) uses the viewer's fixed GPU operations without a per-frame worker call. |
| `video-repair/1` | Use [the FSR planning capability](../client/include/repair_provider.h) with an optional deadline-swap tail. The callback receives timing and phase data with no device handle. Host code validates decisions and owns the fixed shaders, texture history and presentation. Custom GPU programs and direct device callbacks are unavailable. |
| `video-pacing/1` | One base policy plus up to three selected adjustment wrappers. Export [`streaming_pacing_adjustment_v1`](../client/examples/pacing/cushion.c) for a bounded precomputed delay. The wrapper receives its settings and the next selected ID and version. Its worker exits before playback. Combined delay is capped at 8 ms with a 40 ms presentation horizon. Arbitrary per-frame native wrappers require migration. |

The pacing broker samples the viewer's capture clock at commit and on statistics requests. The provider's reader returns the sample for that call. It cannot query an arbitrary host timestamp. Pacing graphs replay bounded canvas commands using the existing 800-pixel layout, height 542 or 582, printable ASCII labels up to 159 bytes and strokes 1–4 pixels wide. The trusted renderer validates the full command list before drawing.

An isolated base pacer can export the following optional C function from its library.

```c
void streaming_pacing_display_v1(Policy *policy, const StreamingPacingDisplayV1 *display);
```

The broker delivers the [display record](../client/include/pacing_provider.h) after open and on changes before planning. Copy it during the callback. `nominal_hz` is the scheduling reference from open. `refresh_hz` is compositor feedback or zero. Check `STREAMING_DISPLAY_VRR_KNOWN` before interpreting `STREAMING_DISPLAY_VRR_ACTIVE`. Adaptive scheduling alone does not establish VRR activity. Linux builds with XCB poll Gamescope feedback, including limiter and tearing, about four times a second on the current server or its matching primary on :0. Other environments get the scheduling reference and unknown compositor state. The worker needs no X socket or DRM handle.

For older Linux X11 policies the isolated dispatcher can serve the same refresh, VRR, limiter and tearing properties through a [private XCB reader](../modules/client/core-vrr/display_view.c). The host identifies Gamescope before policy open. The worker receives an availability marker and bounded updates through the timing channel. The reader accepts only its local root and predefined property names. It cannot open a named display, change a property, discover processes or windows, or forward requests to X. A lost connection clears the view. Policies with the display callback use it directly.

Some Linux timing providers select a drawing budget from the stream profile.
On playback, the broker encodes the negotiated format using the [profile
table](src/video/profile.rs). The timing worker sees a fixed executable label
and at most one `--profile` argument in a sealed file at `/proc/self/cmdline`.
The worker has no procfs mount. The file contains no endpoint, application
ID, launch options, file paths or credentials. A standalone policy check
has no stream profile.

Older policies may report completed frames through `tsuki_timestamp_stats_v2`. Only the policy worker reads this structure. It checks the versioned length, open state and latest ring entry against the committed frame and copies one [timing detail](../client/include/pacing_provider.h). The presenter matches both the frame and submission time again. The clock function stays in the worker. A missing queue suffix means the sample has no queue measurement. Access through viewer hooks still requires the pacing metrics scope.

On Windows a noninteractive station selects the embedded headless dispatcher automatically. Libraries importing USER32, general SDL APIs or D3D can fail there. Pure host/session, data, codec, filter, hook, focused desktop, CPU source, windowless RGBA, snapshot and planning callbacks can run without a display. The trusted viewer can separately verify hardware decoder output without presenting a window.

For headless Windows `audio-output/1` only, a private `SDL2.dll` forwards seven functions to the virtual audio sink. Import only `SDL_AudioInit`, `SDL_AudioQuit`, `SDL_GetCurrentAudioDriver`, `SDL_OpenAudioDevice`, `SDL_PauseAudioDevice`, `SDL_GetAudioDeviceStatus` and `SDL_CloseAudioDevice`. The facade also supplies a local `SDL_GetError` diagnostic. A provider receives no system SDL library or physical device. The worker accepts S16 and F32 callbacks and returns S16 samples to the trusted viewer's playback driver. Interactive Windows sessions retain the regular SDL adapter. The trusted Windows audio pump uses a private high-resolution timer when available to refill short periods without changing the system clock or adding extra prebuffering.

On Windows, DirectSound can report playback before the device starts draining its queue. At open and reconnect the broker waits for two reads of one silent sample frame each, with a shared 100 ms budget. This keeps device startup out of the provider’s callback cadence. The [startup test](native/tests/directsound.cpp) covers delayed consumption, a stopped endpoint, cancellation, queue failure and timeout without requiring a sound device.

When the resolved output setting is `WinMM` and SDL lacks that driver, the Windows broker opens the default wave output device. It primes the playing buffer and at least 40 ms of whole periods in private storage. A 10 ms callback primes five periods. A 20 ms callback primes three.

For periods up to 20 ms the broker reserves two spare headers. After priming it spaces refills at the provider's cadence, even if the device returns several buffers together. It replenishes a low queue immediately and waits for the device when the ring is full. If the private high-resolution timer fails, the broker returns to device notifications at the original queue limit. The queue never exceeds 100 ms beyond the playing period. Only the broker manages device events, resets and teardown. The provider cannot select another device, open a recording path or submit a buffer address. Run [the Windows playback test](native/tests/wave_output.cpp) with a default output available to check silent playback, timing, period bounds, reset and close.

## Focused local actions

An operator can set `STREAMING_LOCAL_SHORTCUTS` in the viewer process environment
before launching playback. Use comma-separated entries of the form
`core.desktop-input.example:<lowercase image SHA-256>:show-stats`. Authorize
each of `show-stats`, `hide-stats`, `windowed` and `borderless` separately.
An isolated provider has none of these permissions by default. A new binary
needs a new digest. Remove an entry and restart playback to withdraw it.

The selected keyboard mapper can request one of these actions in a single
`STREAMING_LOCAL_ACTION` report on a focused key press. A poll, watcher,
key release or mixed batch cannot switch modes. The trusted viewer rechecks
focus, stream and provider activation and drops pending work on suspension.

## Cooperation and timing

For independent processing of decoded GameStream audio, use [viewer audio scopes](viewer.md#process-decoded-game-audio).
Request only the right to observe recent samples or set a bounded gain, balance, mono
and ceiling instruction. Both require operator approval. Existing `audio-output/1`
providers continue to own submission, backpressure and clock reporting.

Use manifest dependencies for discovery. A media or external pacing provider can implement `streaming_bind_apis_v1` for the core clock, resolved metadata and same-image API tables. A dependency in a different library cannot export a C function pointer across a process boundary. Convert that interface to [typed messages](#a-dedicated-control-hook) or a supported continuation. No worker can load a sibling artifact by path.

For stackable filters and legacy draw effects or viewports, implement `streaming_support_v1`. The trusted selection fixes the immediate neighbor and its claim. During a callback each eligible continuation may run once for the current frame. A filter can change pixels before and after the call. A drawing wrapper receives the result in its own private target. The desktop mapper can return `STREAMING_DESKTOP_DEFAULT` to delegate to the application's normal path. [The optional filter example](native/tests/isolated_stack.c) runs with or without its neighbor.

### Thread and copy costs

The viewer may start a retained layer with no image inputs while a separate
worker processes the effect. Each channel serializes its own replies. A
different role calling into the layer's worker first drains and saves the
pending reply. Only the original instance with identical frame metadata can
consume it. The compositor still waits for the current frame.

On Linux, desktop GL presenters on the same render thread, context and
physical GPU can keep one private Vulkan allocation device until the last
participating presenter closes. Driver setup and teardown run on a helper
thread without a GL context. This device only allocates memory. Each worker
still receives fresh dedicated textures after authorization and clearing,
including on a return to a previously used size. A failed allocation drops
the device so a subsequent request can initialize it again.

Software overlay workers can use a private output mapping on Linux and
Windows. Only an opened layer can receive one. The broker selects a power
of two from 1 to 32 MiB, enough for a full 3840×2160 RGBA menu. Each
mapping has a fixed length. Resizing can replace it with a larger mapping
only after acknowledgement. The broker offers each size at most once
per open layer, so all offers together stay below 64 MiB. Only pixels
are shared, separate from the control channel, filter mappings and other
layers. The viewer derives the rectangle and transfer size from checked
private metadata. If the mapping is unavailable or the rectangle is
larger, it expects exactly that rectangle in the response instead.

On Linux and Windows, an unwrapped filter input of at least 256 KiB can
use one fixed-size mapping per open instance. The viewer copies only the
declared planar pixels into this allocation. The worker gets read-only access
and runs mutable callbacks on private storage. Linux discards private pages
between calls. The ordinary verified full or changed-range response still
applies. Unsupported systems and wrappers keep the byte transport. The final
filter in a chain can still use its own mapping.

The viewer and the filter worker keep their existing CPU affinity during
the exchange. The operating system can move the threads to available cores
when another application loads the core used during setup.

The SDL hardware callback never waits for the package. A dedicated pump requests a period when queued playback falls below one period. Decoded playback asks for clock, feedback and metric readings alongside its submission. An extended focused mapper can return a pulse in the same reply as the current poll. The viewer checks the activation again before accepting each sample. Direct protocol sinks retain separate clock reads.

Session observations use a bounded queue per hook with eight sample and sixteen message slots. Late events produce gaps. The dedicated peer hook below has its own control thread. Drawing plans and pacing adjustments need no per-frame IPC. An unchanged source image returns only its ID after the initial transfer. Keep the ID stable until pixels change.

Legacy callbacks returning a decision for the **current** input, packet, picture or deadline still wait for a bounded result. These include focused and controller mapping, decoder send/receive, CPU filters, legacy effects, layers, viewport and redraw, render submission, repair decisions and the base pacing policy. Legacy filter and drawing continuations share the same wait budget. Audio and data sinks return explicit backpressure to their submitting thread. Stream I/O callbacks run synchronously on the session worker. Do not put blocking I/O in these callbacks. Use a plan or a dedicated control hook when the result can be prepared in advance.

Independent media exchanges have a five-second startup and a two-second operation deadline. Ordinary calls start the timer after channel acquisition. Wrappers start it before acquisition. Nested callbacks share the ancestor deadline including time spent waiting for another worker, with at most six levels. The deadline bounds failure handling. It does not guarantee meeting a display deadline. One session turn permits up to 128 reverse calls sharing 16 MiB of callback traffic. An invalid frame or failed exchange cannot be replayed with a broader grant.

## A dedicated control hook

Use the [example binding](../client/examples/peers/session-hooks.double.json) and [C implementation](../client/examples/peers/double.c) for an optional group method. The same table can run independently when the peer is unavailable. A `controlPeer` hook gets a private worker and a separate control thread for one session. It receives its own settings and the monotonic clock. It gets no overlay state, transport fields, unit bytes, app or device identity, viewer actions or network operations. Do not combine this declaration with a library alias, API imports or native exports. Use the [group adapter](../groups/README.md) for the peer.

The operator adds a `message_ports` entry to the reviewed group. For this example the meter must be a dedicated worker with `double` in its allowed entries and **no additional grants**. Pin the compiled session hook separately, including its exact release and lowercase SHA-256. The binding requests a method but confers no approval.

```json
{
  "message_ports": [{
    "id": "core.session-hooks.double",
    "contract": "session-hooks/1",
    "release": "1.0.0",
    "image_sha256": "REPLACE_WITH_THE_ACTUAL_64_HEX_DIGITS",
    "interface": "example.meter",
    "major": 1,
    "min_minor": 1,
    "method": "double"
  }]
}
```

Run `tsuki plugins peers-v1 inspect /absolute/review.json` and verify the full review and installation against the user's decision. The receipt is a digest. Keep approvals in trusted application storage and never automatically echo an inspection result into a launch. Start the approved session with `tsuki plugins peers-v1 stream /absolute/review.json APPROVED_RECEIPT ADDRESS APP-ID` and the usual stream options, or use `Client::stream_with_peers`. The group is fresh per attempt. Native mode cannot receive this group. Existing host authentication, app selection and playback checks still apply.

The hook's `connected` JSON contains only `peer` with `interface`, `major`, `minor` and `method`, or `null`. Poll every 10–1000 ms. Return `STREAMING_HOOK_PEER` with a tag, message zero and a single UTF-8 JSON value of at most 8192 bytes. The caller cannot supply a target. One proposal can be outstanding per hook with a 500 ms deadline including queue time. A successful `result` receives the same tag and a JSON value up to 8192 bytes. Ignore late work on disconnect. Do not blindly retry an ambiguous outcome.

Approving a port permits disclosure of **anything available to that hook**, including its own settings, to that peer. Never give the hook sensitive settings if that disclosure would be inappropriate. The dedicated peer cannot receive files, private state, further calls or deferred privileges. Editing the review, revoking the group, losing a worker or ending playback invalidates further messages. Active workers retain only the pinned image. An image replacement needs a fresh review and session.

## Verify one installed backend

Run in a disposable package with a C compiler and SDL2 development files. Use the first line on Linux. Use the second on a noninteractive Windows station. The script builds each provider once and checks the same image in explicit trusted and default isolated executions. It exercises discovery, authorization, audio and data, clock, decoder policy, exact planar hashes, and two filters together and separately.

```sh
python3 runtime/tests/test-isolated-providers.py /path/to/streaming-client
python runtime/tests/test-isolated-providers.py C:/path/to/streaming-client.exe --headless
python3 runtime/tests/test-isolated-providers.py /path/to/streaming-client --headless --bindings --rgba
python runtime/tests/test-isolated-providers.py C:/path/to/streaming-client.exe --headless --bindings --rgba
python3 runtime/tests/test-isolated-providers.py /path/to/streaming-client --headless --measure
python runtime/tests/test-isolated-providers.py C:/path/to/streaming-client.exe --headless --bindings --measure --measure-stack
python3 runtime/tests/test-media-peer.py /path/to/streaming-client /path/to/streaming-peer-worker
```

`--bindings` checks a same-image API import and a separate library that is deliberately unavailable to the isolated caller. `--rgba` also builds the public [luma monitor](../client/examples/render/README.md), selects it in the player and checks five submitted frames with SDL's dummy output. Use `isolated_rgba_target` below to compare pixels. Run `--rgba` separately from the planar measurement modes so the renderer does not affect timings.

The optional measurement hashes 120 synthetic 1080p YUV420p8 frames before and after filtering. Elapsed time includes startup and shutdown. Linux reports child CPU and samples process-tree RSS every 5 ms. Shared pages count for each process. On Windows the script uses the existing player process handle to report backend CPU time and peak working set when available. Those Windows values exclude workers.

The traffic counter totals all framed messages sent and received in the fixture's decode loop, excluding setup, teardown and local copies. The fixture changes one luma byte. The decoder reply carries a full picture. An eligible filter receives the picture through the separate mapping, so that copy is excluded from the traffic counter. A filter returning identical pixels needs no reply pixels. When it saves at least 25%, the worker returns up to 64 ordered spans covering the changed 4 KiB blocks. The receiver checks the complete table, lengths and bounds before writing any pixels. Scheduled candidate frames use the same sparse replies and distinguish accepted duplicates from declined frames. Other changes use a full reply. This test measures software overhead without presentation, live network or GPU execution.

`--measure-stack` also exercises a wrapper that changes pixels before and after a selected filter. Each frame takes six exchanges, including four full pictures and two sparse updates when the last filter uses a mapping, or five full pictures with byte transport. A mapping offer adds one initial exchange. The viewer lends the original filter input to the transport and reuses the wrapper's own reply buffer for the checked neighbor call. No worker receives another worker's storage. The test checks both hashes against independently computed values in each mode.

Run the [loopback connected-peer test](src/plugins/native/protocol/peer_tests.rs) with `cargo test --manifest-path runtime/Cargo.toml --locked --lib isolated_connected_provider -- --ignored --test-threads=1`. Substitute one of the following names for other checks. All require real SDK User isolation. The tests use synthetic inputs and do not certify physical devices.

| Test | Observable result |
| --- | --- |
| `isolated_provider_callbacks` | Match arrival and decoder times and ordered presentation feedback by ID. Also check PCM and records, clocks, feedback, viewport, candidate frames, source and repair decisions. Linux uses `SDL_VIDEODRIVER=dummy` for software presentation. Windows GNU uses an offscreen WARP device for the trusted repair passes. |
| `isolated_focused_delivery` | Use `SDL_VIDEODRIVER=dummy` and a synthetic viewer connection. Verify remapped press and release, pointer motion, a consumed local shortcut, an unmodified key and the release of held input on suspension. The session sink records normalized reports in memory. |
| `isolated_connected_provider` | Synthetic loopback only. Echo exactly 65,535 bytes through authorized host and session providers, reject zero and over-limit calls, stale requests, missing grants, wrong endpoints and revocation. |
| `isolated_audio_period` | Verify callback playback against SDL disk output in a temporary directory. Check two sets of three exact stereo periods across a reset, in S16 and F32, with no physical audio device. |
| `isolated_call_costs` | 400 decoded PCM blocks, 400 audio views and 400 focused polls in each mode. Check every response, one exchange per isolated call, reset, revocation and measured p50/p95 time. |
| `isolated_rgba_target` | Set `SDL_VIDEODRIVER=dummy` in the trusted viewer on Linux or Windows GNU. Reject native GL and Vulkan window requests in workers before open. Compare every RGB pixel through accepted frames, skip and reset using the windowless provider. No SDL import in that renderer. |
| `isolated_rgba_layout` | Compare 255 × 253 offscreen images with all 8-bit and 10-bit 4:2:0 and 4:4:4 plane layouts and presentation flags. |
| `isolated_hook_projection` | Two installed hook declarations, their separate route and sample scopes, and a paired TLS loopback target. |
| `isolated_pacing_callbacks` and `isolated_pacing_adjustment` | All 28 table callbacks, capture clock, graph primitives and selected wrappers. On Linux the independent fixture also implements the eight optional Wayland playout exports. |
| `isolated_stock_pacing` | Compare stock native and worker policy decisions across 240 synthetic presentations, capture endpoints, repair and GPU timing. Linux exercises playout through RTP wrap. Windows GNU compares 144 repair decisions with individual requests. Exactly 142 ready frames must pair when both roles are embedded. A signed replacement for either role requires separate workers and zero paired requests. |
| `isolated_repair_pixels` | Linux offscreen SDL OpenGL. A real user worker asks for a phase shift, observes without changing a frame and proposes an invalid deadline. Read back both the reconstructed frame and the untouched originals. `modules/client/core-repair` also has a `gl21` CTest for the compatibility shaders. |
| `isolated_stock_repair` | Compare all fields in 288 native and worker repair decisions under reset, changing picture size, loss and clock wrap. Linux also exercises stall plans, earliest deadlines and observation-only frames. No graphics resources are allocated. |
| `isolated_stock_media` and `isolated_stock_close` | Check grayscale tables, desktop preferences, controller selection maps, input policy, HUD layout, 3,840 decoded stereo frames including packet loss, and denial after closing a role while its sibling remains active. |
| `isolated_stock_desktop` | Set `SDL_VIDEODRIVER=dummy` and `SDL_AUDIODRIVER=dummy`. Compare native and isolated desktop setup with nine local event kinds, five output reports, direct and trackpad gestures and release on focus loss. |
| `isolated_stock_policies` | Compare Multiseat lookup, menu, verification and preparation outcomes. Check transport plans, extension eligibility, numeric offers and encrypted surround mapping. |
| `isolated_viewer_picture` | Compare the same light meter on 8-bit and 10-bit, 4:2:0 and 4:4:4 input with separate playback approval. Check denial, revocation, single consumption and private delivery. |
| `isolated_viewer_audio` and `isolated_pcm_device` | Verify observer and mix grants with two independent hooks, exact packet transformations before output, denial and revocation. The device variant records only the SDL disk driver in a private child. |
| `isolated_draw_continuation` and `isolated_draw_layers` | Linux only. Set `SDL_VIDEODRIVER=offscreen LIBGL_ALWAYS_SOFTWARE=1` for pixel comparisons with and without the neighboring effect or secondary source. The layer test also checks F8, redraw, focus and viewport composition. |
| `isolated_shader_upscale` | Same Linux offscreen setup. Checks 12 alternating 480×270 frames drawn at 960×540. Set `STREAMING_DRAW_GPU=core.video-draw.scale-luma=<PCI address>` to require worker hardware acceleration. |
| `isolated_filter_adjusts_luma_and_rejects_incorrect_identity` | Linux or Windows GNU. Set `STREAMING_REQUIRE_MAPPED_FILTER=1` to require that three successive calls send only metadata through the control channel. Checks saturation, unchanged chroma, fresh input on reuse and binding identity. |
| `isolated_scaler_settings` | Linux offscreen GL with a released Scaler. Checks the public settings save and load path in a temporary profile and compares rendered frames for FSR1, MAKO, debanding and dithering. |
| `isolated_picture_settings_windows` | Windows GNU with Picture Effects in `STREAMING_TEST_PLUGINS`. Drive five configurations through live settings, verify the RGB8 and RGB10 results on the trusted D3D11 device and withdraw the grant. |
| `isolated_vulkan_scaler_pixels` | Linux offscreen Vulkan. Point `STREAMING_TEST_PLUGINS` to an unpacked Scaler release's `out` directory. Checks four alternating frames in each of the five PyroWave formats, including 10-bit PQ. A separate diagnostic layer requests the output pixels. To require texture sharing, select a GPU for both `core.video-draw.xanderfrangos.scaler` and `core.video-draw.probe` and set `STREAMING_REQUIRE_SHARED=1`. |
| `isolated_draw_overlay_pixels` and `isolated_vulkan_overlay_pixels` | Exercise repaint, retained movement, unchanged frames, hide and show. The GL test also checks resize and can require the software pixel mapping with `STREAMING_REQUIRE_MAPPED_LAYER=1`. Run first without GPU grants, then with `STREAMING_DRAW_GPU=core.video-draw.marker=<PCI address>` and `STREAMING_REQUIRE_SHARED=1`. |
| `throughput_scaler` | Linux offscreen with a released Scaler. Set `BENCH_ROOT` to the absolute core-plugins folder, `BENCH_RES=2560x1440x3840x2160`, `BENCH_MS=60000`, `STREAMING_DRAW_GPU=core.video-draw.xanderfrangos.scaler=<PCI address>` and `STREAMING_REQUIRE_SHARED=1`. Add `BENCH_PACED=1` to submit at 120 Hz. To test a stack, include Graphs and the controller menu in the same folder, select Graphs separately and set `BENCH_OVERLAYS=visible` or `hidden`. `BENCH_PICTURE=1` adds SDL IYUV upload. `BENCH_REQUIRE_120=1` requires every paced frame to complete by its absolute deadline. SAMPLE records filter (including arrival and optional decode), draw, synchronized present, total, elapsed, effect and first two layer callbacks in microseconds. The last column is elapsed nanoseconds, used for deadline checks. Callback durations can overlap. To include hardware decoding and upload set `MOONLIGHT_TEST_RENDER_NODE` to a VA-API render node and `BENCH_BITSTREAM` to a clip of access units, each prefixed by its four-byte big-endian length. Set `BENCH_CODEC` to `h264` (default), `hevc` or `av1`. Use one independently decodable GOP (first frame is the only key frame, no reordering, alternating neutral luma 60/191 at the first quarter and 191/60 at five eighths across the center row). Hook reports include simulated transport, decode and present-call events. No scanout feedback is synthesized. |
| `throughput_scaler` on Wayland | With a dedicated Wayland display set `SDL_VIDEODRIVER=wayland` and `BENCH_WAYLAND=1` to present fullscreen with V-Sync and request real presentation feedback. Match the measured frame IDs from `warmup + 1` through `submitted - 1` to the `[wayland] presented` records. Reject missing, duplicate or out-of-order IDs and check their timestamp intervals. `BENCH_REQUIRE_120` still measures the synchronous caller deadline, which includes any wait for V-Sync. Evaluate that separately offscreen. |
| `BENCH_TRACE_STAGES=1` | Split the first `SAMPLE` column of the Linux Scaler benchmark. Each `INPUT_STAGE` row gives the frame ID followed by elapsed microseconds for display polling, arrival hooks and metadata, decoder submission, decoder output, decoded hooks and counters, and the video filter. These are wall times, including any waits. |
| `BENCH_VERIFY_PIXELS=1` | Optional additional readback for the 4K decode fixture with the default visible right-hand Graphs panel. Check both alternating brightness controls and a dark region of the panel on every measured frame. `PIXEL` logs give the frame ID, both red values, dark pixel count and a diagnostic fingerprint of the bandwidth strip on redraws. Use the `UPDATE` indices to identify redraws. This adds work before the swap. |
| `isolated_draw_windows` | With a compatible Scaler release in `STREAMING_TEST_PLUGINS`, set `STREAMING_DRAW_GPU=core.video-draw.xanderfrangos.scaler=hardware` and `STREAMING_REQUIRE_SHARED=1` to require hardware texture sharing. Set `BENCH_OVERLAYS=visible` to test 4K composition and removal of Graphs. Leave GPU and sharing options unset for WARP. For hardware pacing, select both draw libraries, or select only Scaler and set `STREAMING_REQUIRE_MAPPED_LAYER=1` to require a software overlay. Set `BENCH_REQUIRE_120=1` for strict deadlines. |
| `isolated_viewer_menu_navigation` and `isolated_viewer_menu_shortcut` | Optional Linux in-stream menu fixture. Point `STREAMING_TEST_MENU_DIR` at its core-plugins directory for Start+Y. For `STREAMING_TEST_MENU_SHORTCUT_DIR`, enable both [navigation extensions](viewer.md) and configure Start+Select. The test taps both buttons between polls, checks focused capture, drives menu actions and revokes access. |

On Linux, use `c++ -std=c++17 -pthread -Iclient/include runtime/native/tests/gl_allocator.cpp -o check-allocator && ./check-allocator` to test context and device matching, distinct descriptors, failure recovery and off-thread teardown with a [stand-in allocator](native/tests/gl_allocator.cpp).

Use `c++ -std=c++17 -Iclient/include runtime/native/tests/layer_buffer.cpp -o check-layer && ./check-layer` on Linux or Windows GNU to check mapping growth, failed upgrades and separation of old and new pixels. The [layer test](native/tests/layer_buffer.cpp) uses anonymous OS mappings without a graphics device.

Run the [planar codec checks](native/tests/planar_ranges.cpp) from the SDK root with `c++ -std=c++17 -Iclient/include runtime/native/tests/planar_ranges.cpp -o check-ranges && ./check-ranges`. They cover unchanged, disjoint, fragmented and dense images and reject malformed spans before changing any destination pixel.

### Local filter executables on macOS

Use a native thin Mach-O executable with the existing `video-filter-worker/1` binding. Import the binding and .worker in the trusted manager and explicitly enable its local ID. Codesign the helper with a matching embedded Info.plist identifier of `local.streaming.filter.local.video-filter.NAME` and only `com.apple.security.app-sandbox=true`. Signing proves consistency, not publisher trust. The user still chooses the exact local artifact. Distribution signing and notarization remain the distributor's responsibility.

One private socket pair carries settings, 56-byte metadata and tightly packed frames for that filter. Activation rotation expires the channel. No extra network, file, audio or input privileges are requested. A failed signature, protocol or deadline retires only that process. Other approved filters retain their order. Local libraries, direct GPU access and sampled overlays are unavailable on this route. Packaged libraries use the separate sealed media route below.

Run `python3 runtime/tests/test-apple-filters.py /absolute/path/to/streaming-client` in a fresh developer build. The test creates temporary ad hoc helpers and a disposable portable profile. Signed decoder and renderer helpers process synthetic pictures without a display.

### Sealed media libraries on macOS

Build one native thin dylib exporting the usual SDK media provider ABI for each selected role. Use a private output directory and run `python3 runtime/tools/package-apple-media.py provider.dylib core.audio-output.pcm.media --sign -` from the SDK root for local testing. The example assumes that exact provider ID. Substitute the actual ID for other bindings. This requires clang++, SDL2 development headers, pkg-config and Apple's signing tools. Ad hoc signing checks local consistency only. The distributor must authenticate the entire package and qualify any release signing and notarization separately.

Place the .media and matching JSON binding in core-plugins beside a standalone backend or in Contents/Resources/core-plugins before signing a bundled application. Use one artifact per library. For a multi-role library pass `--binding core.ROLE.NAME` for each companion listed in its JSON manifests. The library ID and up to 31 companion IDs are sealed in Info.plist. The broker checks membership on activation and when sharing an existing channel. The list cannot grant any callback, input, viewer or GPU permission. The SDK never signs an image during activation. A .media file and a bare dylib for the same library are ambiguous and refused.

The operator selects a trusted package. The application checks the command and grants before dispatch. The 64 MiB bounded snapshot contains TSMEDIA1 followed by four little-endian u32 length-prefixed fields in order, Info.plist, MacOS/worker, Frameworks/provider.dylib and _CodeSignature/CodeResources. The broker selects all paths. It verifies the native image types, exact local.streaming.media.PROVIDER identifier, metadata, sole App Sandbox entitlement and code signature seal. It starts a temporary helper with a cleared environment and one private socket, and retains its staging directory until the child is reaped. Media callbacks use the existing bounded media protocol. Application callbacks keep their normal grant, caller, generation and deadline checks. Losing a channel retires it. Reopen a new instance after failure.

Package a `video-pacing/1` policy as `core.vrr.NAME.media` with a matching binding. The packager automatically builds the timing helper for this name or `core.vrr.media` and also needs libavutil headers. The viewer keeps the clock, presentation and graph canvas. Each signed policy or adjustment receives bounded values through its own socket. Replies must match the request, activation, serial number and deadline before the broker can accept them. No display, shared memory or GPU entitlement is added. Run `plugins check-pacing --require-timing-proposals` on the packaged backend to check the selected stack.

A sealed `video-repair/1` planner can advertise `STREAMING_REPAIR_VULKAN_FSR`. This selects the metadata contract. The planner receives a null device and no frames, textures or shader code. The trusted SDL presenter accepts only validated timing, phase and stall decisions for the current originals. Rendering on macOS uses OpenGL 2.1, GLSL 1.20, EXT framebuffer objects, floating-point textures and 8-bit 4:2:0 input. The planner cannot replace a renderer or skip those prerequisites. A rejected decision leaves the current original visible and disables repair for that stream.

The headless worker can process PCM, controller snapshots, planar frames, RGBA results and [reviewed connected I/O](stream-providers.md). The trusted application owns devices, dialed peers and presentation. For legacy controller and audio callbacks or custom drawing, build the private SDL archive with `python3 runtime/tools/build-apple-virtual-sdl.py /path/to/sdl2-sys-0.39.0/SDL /tmp/private-sdl` and pass `--virtual-sdl /tmp/private-sdl/build/libSDL2.a` to the media packager. This copies SDL 2.32.10 to a new directory. Its joystick backend accepts only virtual devices. The helper implements the SDL audio queue over the bounded broker protocol.

The interactive worker renders into a private CGL 4.1 context. Ordinary overlays and legacy effects exchange bounded sRGB pixel rectangles with the GL 2.1 presenter. Software rendering is the default. For a hardware-backed context the trusted launcher can select a draw binding and, if different, its library. For CLI tests use `STREAMING_DRAW_GPU=core.video-draw.name=hardware` or `STREAMING_DRAW_GPU=core.video-draw.name@core.controller-source.other=hardware`. The choice controls the SDK context. App Sandbox itself is not a per-GPU access control. Only a valid same-family launcher identifier can inform an overlay's automatic style. Private launch notes never enter the worker.

#### Private IOSurface output and HDR

A paired picture effect that already receives its own video-filter input can export the marker symbol `streaming_filter_surface_v1` to request an output-only target. The effect must accept an empty image list and declare no picture or history capabilities. The broker requires an active hardware grant for the isolated picture role and a matching signed worker. The marker grants no access by itself. By default, decoded input travels as bounded planes. The worker can read and write its own result allocation. It never receives the viewer's window, drawable, context, other layers or frame history through this path.

During spawn the broker briefly registers a one-use rendezvous send right in an empty Mach slot and restores the previous registration. An unrelated child could inherit the rendezvous during that interval. The broker checks the kernel audit PID against the unreaped worker before accepting a channel. Only the broker allocates surfaces, capped at 128 MiB, and sends an IOSurface Mach right over that channel. The existing supervised socket carries the dimensions, format and generation. No global IOSurface ID, named service, additional entitlement or worker-selected host storage is involved. Treat every output pixel as untrusted. The worker finishes CGL writes before replying and the presenter finishes reading before reuse. A retired surface stays private to that session even if the worker retains a reference.

The presenter uses BGRA8 for SDR and an FP16 PQ BT.2020 result for negotiated 10-bit HDR streams. Metal converts PQ to extended linear BT.2020 at 100 nits per unit, composites the SDR UI and presents an RGBA16Float EDR layer. Core Animation receives the reference scale and uses system default mastering metadata. If the provider declines or sharing is unavailable, Metal uses the original 10-bit planes. The SDL repair planner and legacy 8-bit effects do not process HDR. Set `STREAMING_DISABLE_IOSURFACE=1` to exercise the fallback. The legacy path downloads hardware frames for the filter.

#### VideoToolbox and isolated Metal effects

A sealed, paired effect can opt into two additional worker-local symbols. `int streaming_metal_prepare_v1(void *context)` must succeed during open. `int32_t streaming_metal_effect_v1(void *context, const StreamingDrawFrameV1 *frame, IOSurfaceRef input, IOSurfaceRef output)` takes the place of the planar filter and draw pair for a resident frame. Both pointers are borrowed within the worker. Return 1 only after all GPU writes are complete, 0 to display the unmodified original, or a negative error on failure. This contract gives no access to a drawable or to VideoToolbox’s reference pool.

The broker requires the filter and selected effect to share the same live channel and the effect to hold the hardware grant. An extra filter, repair, pixel observer, picture-reading layer, motion check, digest or unsupported layout keeps the planar path. The linked decoder retains the original bi-planar image with its frame. Core Video maps it to two Metal textures. During the timed callback the broker copies both planes on the GPU into a separate session-local NV12 or P010 surface and waits on a local fence. Only that disposable image and the separate result are shared through the existing private port. Assume workers can retain or modify anything they receive. Never use the disposable image as a fallback source. The worker renders top-down BGRA8 or FP16 PQ and waits on its own local fence before replying. No shared event handles cross processes. Normal presentation reads no pixels back to the CPU.

Set `STREAMING_DISABLE_VT_METAL=1` to keep output sharing and force the planar filter. `STREAMING_VT_STATS=1` reports retained and downloaded decoder frames and the Metal presentation counts at teardown. Presented feedback is asynchronous and may still be pending for the last frames. For performance tests use `--benchmark-seconds=3` with the hardware decoder and no scanline diagnostics. Count every successful effect after the benchmark start, including the staging blit, worker IPC and GPU completion. Report warmup separately. Check decoded, submitted and applied counts before comparing latencies.

On a visible HDR display, generate a test stream with `python3 runtime/tests/make-apple-hdr.py steps.hevcau` using FFmpeg and libx265. Run `python3 runtime/tests/test-apple-hdr.py /path/to/streaming-client /path/to/scaler/core-plugins steps.hevcau`. The test checks Metal presentation feedback, display headroom, eight PQ steps, the HUD path and unapproved and disabled sharing. `STREAMING_METAL_DIAGNOSTICS=1` reads one scanline from the drawable every 60 frames and logs sampled values. Use only with test content. For timing, leave diagnostics off and use `STREAMING_DRAW_TIMINGS=1` to log per-effect callback duration in microseconds. This excludes decode, the paired filter and presentation.

The signed offscreen launcher scene is packaged separately by Tsuki. Direct render-device sharing remains unavailable. A bare dylib is refused. An explicit Diagnostics opt-out permits trusted native libraries with full access and refuses .media workers. The built-in application policies remain linked on macOS. They are separate from the signed external providers. App Sandbox alone does not establish publisher trust, isolate arbitrary application secrets already given to a role or qualify shared storage across versions of one identity.

Run `python3 runtime/tests/test-connected-review.py /path/to/streaming-client` and `python3 runtime/tests/test-apple-filters.py /path/to/streaming-client`. Build the runtime test executable with `cargo test --manifest-path runtime/Cargo.toml --lib --no-run` and pass its path as the second argument to `python3 runtime/tests/test-apple-media.py /path/to/streaming-client /path/to/runtime-test`. The last suite uses a synthetic controller and in-memory PCM samples.

Run `python3 runtime/tests/test-sealed-pacing.py /path/to/runtime-test --player /path/to/streaming-client` on macOS for sealed pacing preflight, callback and fault tests. The same test without `--player` on Linux exercises the framing, broker and cleanup in a User worker. It cannot verify Apple bundle loading, code signatures or App Sandbox enforcement.
