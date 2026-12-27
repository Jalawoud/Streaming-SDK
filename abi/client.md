# Streaming client

Build with Cargo feature `client` and the [native runtime dependencies](../runtime/README.md).
The trusted application opens domain `client` on its main thread with
`{"name":"Example Viewer","id":"org.example.viewer"}`. Optional strings are
`version`, `windows_launcher`, `usbip_env`, `haptics_probe_env`, `private_data`
and `bundled_plugins`. Supply existing absolute directories for the last two.
The first syntactically valid application configuration reserves this process's
static identity, even if runtime initialization fails. Restart to reconfigure.
Keep the library loaded for the life of the process.

Calls are synchronous. Inputs and results are JSON unless identified as raw
bytes. No-argument calls accept empty input. Successful commands return null
unless otherwise specified. Malformed requests fail with INVALID and runtime
errors with FAILED. Avoid logging pairing callbacks or host data.

## Startup and control

* `version` returns the runtime version. `worker` returns null for interactive
  startup. For an audio subprocess it runs the worker and returns success as
  a boolean. Exit the subprocess with that status before opening UI.
* `main` dispatches the complete SDK CLI using process arguments. It consumes
  the player and returns success as a boolean. Close the handle afterwards.
* A second thread can open another `client` with `{"cancellation":true}`,
  call `stop` to request local disconnection and close its own handle.
  This never quits the game on the host. The main thread can install the
  optional process Ctrl+C handler once using `interrupt_flag`, query the flag
  with `stopped` and clear it with `reset_stop` before starting another session.

## Browsing and pairing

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
  bytes on successful submission.
* `client.<provider>.close` receives empty input and closes the instance.
  Return empty bytes. Do not retain frame pointers after callbacks.

This bridge covers CPU frames and copies replacements. Native timing metadata,
GPU handles, pacing and other linked device tables are outside this adapter.
For standalone presentation hooks and timing snapshots see the viewer domain.
