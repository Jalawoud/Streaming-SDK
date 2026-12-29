# Streaming client

## Read-only client decisions

Build the ABI with `--no-default-features --features client-values` for local
planning without the native player. This feature includes `client-api`.
The `client` domain has four methods and no service exports. It never retains
a peer. Open with `{}` for `mode`, `presentation` and `version`. Use a supplied
snapshot at open to evaluate `session_action`.

```json
{"snapshot":{"state":"MJOLNIR_SERVER_BUSY","app":42,"paired_session_control":true}}
```

With this snapshot, call `session_action` with `[42,true]`. The reply is
`{"action":"ResumePaired","resume":true}`. A conflicting app ID or resume
request fails. Calling without a snapshot returns `STREAMING_INVALID`.
These three fields are untrusted observations. They cannot authenticate
a host or provide permission to resume. Obtain a fresh snapshot for a new
decision. Opening this endpoint does not connect to any host.

The `version`, [viewer](viewer.md) `runtime.version` and `bridge.constants`
queries report the package version of the runtime source compiled into the
model. They do not indicate that a player has been installed or initialized.
See the [isolated comparison](tests/isolated_client/README.md#client-model-through-the-c-abi)
for valid and rejected requests.

Cargo features add together. Enabling `client` selects the full player
described below even if `client-values` is also enabled. The full player
rejects the snapshot selector and continues to use its own server responses.

## Full player

Build with Cargo feature `client` and the [native runtime dependencies](../runtime/README.md).
The trusted application opens domain `client` on its main thread with
`{"name":"Example Viewer","id":"org.example.viewer"}`. Optional strings are
`version`, `windows_launcher`, `usbip_env`, `haptics_probe_env`, `private_data`
and `bundled_plugins`. Supply existing absolute directories for the last two.
Only successful initialization reserves this process's application identity.
If initialization fails, correct the configuration and open again or retry
`initialize` on the same deferred handle. Once registration succeeds,
changing identity or starting a second player requires a new process.
Keep the library loaded for the life of the process.

On Android, call from SDLActivity's SDL_main with `"android":true` alongside
the application name and id. The SDK checks for a JVM and obtains the
activity's private storage directory from SDL. You may set `bundled_plugins`
to an app-owned native binding directory. This initialization path rejects
explicit private_data and linked providers. Other platforms return UNSUPPORTED
for the Android option without reserving an identity.

Calls are synchronous. Inputs and results are JSON unless identified as raw
bytes. No-argument calls accept empty input. Successful commands return null
unless otherwise specified. Malformed requests fail with INVALID and runtime
errors with FAILED. Avoid logging pairing callbacks or host data.

## Runtime clocks

Read `frame_clock` without arguments for the native monotonic frame clock in
microseconds. Pass a host capture timestamp in microseconds to `capture_clock`
for offset_us, uncertainty_us and generation or null if unavailable. Both
queries also work on a separate handle opened with `{"clock":true}` on the
calling thread. This mode never initializes the player or resets clock state.

## Startup and control

* `version` returns the runtime version. `worker` returns null for interactive
  startup. For an audio subprocess it runs the worker and returns success as
  a boolean. Exit the subprocess with that status before opening UI.
* `main` dispatches the complete SDK CLI using process arguments. It consumes
  the player and returns success as a boolean. Close the handle afterwards.
  CLI playback installs its own Ctrl+C handler. Leave `interrupt_flag` for
  applications running `stream`, `stream_app` or the fixture methods directly.
* A second thread can open another `client` with `{"cancellation":true}`,
  call `stop` to request local disconnection and close its own handle.
  This never quits the game on the host. The main thread can install the
  optional process Ctrl+C handler once using `interrupt_flag`, query the flag
  with `stopped` and clear it with `reset_stop` before starting another session.

## Browsing and pairing

* `browse` accepts a timeout in milliseconds and returns unverified name and
  address candidates. Zero skips multicast. The runtime limits browsing to five seconds.
* `discover` returns a service name in `service` or an array of address/name
  candidates in `hosts`. `host_status` takes an address string and returns
  `status` (candidate, unverified, unsupported with reason, or paired with identity).
* `pair_host` takes an address string. `pair` takes an object with address,
  independently verified host_id and fingerprint strings. Both require a peer.
  Display the raw UTF-8 `client.pin` callback immediately, reply with empty bytes
  and clear the PIN on return. A callback error cannot cancel pairing already
  underway. Recheck host status before retrying.
* `probe` and `library` take an address string and return server fields and
  an apps array. Probe results are unverified. `require_idle` and
  `session_action` (input `[numericAppId, true|false|null]`) use that latest
  server response. Session action returns action and resume fields.
* `catalog` takes an address string and retains the authenticated snapshot,
  replacing any previous snapshot. It returns generation, address, identity,
  name, idle and apps with opaque string id, title and running flag.
  Use `{"generation":1,"id":"123"}` from this result as the selection for
  `cover` (raw encoded image) or `quit_app` (explicit user confirmation required).
  Successful quit invalidates the snapshot.

## Playback

Use `mode` with a string like `"1920x1080x60"` to validate dimensions and
retrieve width, height, fps and pixels. Use `presentation` with
`{"presentation":"fullscreen,1,1","vrr":true,"latency":"--ultra-low-latency"}`
to parse settings and get window, effective_window, vsync, pacing and the
numeric latency policy. Omit latency for off. The other accepted flag is
`--fixed-composition-control`, requiring vsync enabled and VRR disabled.

`stream_app` takes an object with selection and optional options. `stream` takes
address and app strings and optional options. The former binds the selected
identity through the retained SDK snapshot.

```json
{"selection":{"generation":1,"id":"123"},"options":{"video":{"mode":"1920x1080x60","decoder":"software"},"bitrate_kbps":12000,"channels":2}}
```

`fixture_options` sets the next clip's video object. `play_fixture` takes a
file path string and `play_fixture_bytes` takes raw length-prefixed clip bytes.
Both consume the configured video options and otherwise use SDK defaults.

The video object accepts mode, profile, decoder, vaapi ("auto" or an absolute
path), wayland_feedback, overlay, managed_plugins and post_process ("grayscale"
or `{"signed":{"directory":"…","publisher_key":"…"}}`).

Other options follow [Stream](../runtime/src/stream.rs) field names. Numeric
fields are bitrate_kbps, packet_pace_mbps, channels and repair_tolerance_us.
Flags are stereo, host_speakers, mute_inactive, optimize, stats, verify_rgb and
resume. Strings are channel_mask, vrr, timing_file, trace_dir, library_host,
presentation (e.g. "borderless,1,1"), controller ("swap,force,background,mouse"
as 0/1 digits), desktop ("absolute,swap,reverse,grab,trackpad" as digits),
and latency ("off", "scheduled", "composition_control"). Supply layout as a
stats layout object, invocation as an array of bytes, and face_map as an
object containing directory and publisher_key.

On SDL media platforms haptics "physical" or "virtual" enables raw
`client.haptics` callbacks with little-endian controller u16 and sequence u32,
then stereo PCM sample bytes at 48 kHz. Acknowledge promptly with empty bytes.
Samples are best effort. Failures do not terminate playback.

## Runtime plugin manager

Use `plugins.identity` and `plugins.state` for snapshots or `plugins.request`
with a string array for the SDK management protocol. The following methods
return the manager's JSON reply and all have the `plugins.` prefix.

| Methods | Input |
| --- | --- |
| preview_repository, refresh_repository, remove_repository | address string |
| trust_repository | [address, approved fingerprint] |
| install | [repository, id] |
| update, uninstall | id string |
| set_enabled | [id, boolean] |
| save_settings | [owner, displayed revision, settings object] |
| choose | [claim, provider] |

## Linked application media

Set `"linked":{"filter":true,"renderer":true}` at open to register application
defaults through `initialize_with_plugins`. Either flag works independently.
Supply a peer and enable managed plugins on the playback request. Normal
provider selection still applies. The runtime uses the following peer callbacks
for each selected provider (`filter` or `renderer`).

* `client.<provider>.open` receives JSON width, height, fps, format and flags.
  Return success with empty bytes to accept or fail the callback to decline.
* `client.filter.frame` receives the raw planar frame. Return empty bytes
  for passthrough or a replacement frame of exactly the same size.
* `client.renderer.frame` receives the resulting raw frame. Reply with empty
  bytes on successful submission or a single byte of value one for a skipped frame.
* `client.<provider>.close` receives empty input and closes the instance.
  Return empty bytes. Do not retain frame pointers after callbacks.

Both frame callbacks can borrow the read-only `metadata` view of kind
`native.frame.meta` ([StreamingFrameMeta](../client/include/frame_timing.h)) when supplied.
Render submissions also lend `id` and `overlay` byte views (little-endian u64
and u32). Renderer callbacks can borrow `window` of kind `video.window` when
SDL supplied a window. All views expire when the callback returns. This simple
bridge copies CPU frame replacements. Use native tables below for direct access.

## Native playback providers

Open `{"deferred":true}`, bind trusted native resources to that handle and
call `initialize` with the ordinary application configuration plus `providers`.
Each array item uses one of the [native](native.md) registration payloads
under the key `media` or `pacing`. For example

```json
{"name":"Example Viewer","id":"org.example.viewer","providers":[
  {"media":{"binding":{"id":"core.video-filter.example","name":"Example","contract":"video-filter/1","version":"1.0.0"},"entry":"filter"}}
]}
```

Here `filter` names a retained, correctly aligned function pointer variable
of kind `native.media.entry`. Supply a matching `native.media.feedback`
variable using `feedback` for audio or desktop feedback. Pacing uses
`native.pacing.entry` and optional `configure` of kind `native.pacing.configure`.
See the [media](../client/include/media_provider.h) and
[pacing](../client/include/pacing_provider.h) C contracts.
The static runtime manager owns successful registrations for **process lifetime**,
even after player close. Keep all callback code, data, dependency libraries and
runtime instances available until exit. Failed registrations release temporary
pins and leave the deferred handle ready for another attempt. Registration uses
the SDK binding parser and default-provider collision checks before playback.
Use the viewer domain for standalone presentation hooks and timing snapshots.

## Sharing playback providers

Use `streaming_share_v1` with the service name `viewer` after initialization and
before consuming the player with `main`. Open a `native` endpoint with this
service and `{"shared":true}` to use the runtime manager's registered providers,
paths, and application identity. The manager snapshot and native registrations
stay pinned independently. Keep the player open for the lifetime of peer-backed
providers. New peer-backed sessions fail if the player has closed. Supply the
required native authorization callback separately. Share only with trusted
application code that may access the player's settings and registrations.
