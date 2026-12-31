# Controller assist

This independent `controller-source/1` provider uses only the
[public C table](../../include/provider_extensions.h). It works without
other plugins. Normal controls pass through. Hold the left trigger for
gyro aim, or press the right half of the touch surface for A. A known
battery reading of 10% or less suppresses rumble on that controller.

Build from this directory into a disposable client's `core-plugins` folder.

```sh
cc -std=c11 -shared -fPIC -I../../include assist.c -o "$package/core.controller-source.assist.so"
cp controller-source.assist.json "$package/"
```

For a legacy table with the optional telemetry callback:

```sh
cc -std=c11 -shared -fPIC -I../../include legacy-telemetry.c $(pkg-config --cflags --libs sdl2) -o "$package/core.controller-source.legacy-telemetry.so"
cp controller-source.legacy-telemetry.json "$package/"
```

Select **Controller assist** as the controller source. In the trusted
launcher, choose the order, hide any unwanted controllers and explicitly
approve telemetry on each device whose sensor data you want the mapper to
receive. Start a new stream. The host still decides which sensors are active.
Gyro aiming requires a host motion request, gyro support and an approved
controller. The base controls work without that approval.

## Independent stick adjustment

The [Trim session hook](trim/trim.c) works with the stock SDL mapping or
alongside Controller assist. It uses a private worker and the existing
`viewer/1` interface. Build it from the same directory as `assist.c`.

```sh
cc -std=c11 -shared -fPIC -I../../include trim/trim.c -o "$package/core.session-hooks.trim.so"
cp trim/*.json "$package/"
```

On Windows GNU use `gcc`, omit `-fPIC` and name the file
`core.session-hooks.trim.dll`. Enable the session hook and its matching
client protocol in a test package. Approve the stick activity prompt.
A small tilt of either stick on player one prompts once for a dead zone
just above the observed movement and 40% rumble. Only the trusted viewer
can apply the proposal. The same hook works after removing Controller
assist. Removing Trim leaves the controller source's mapping unchanged.
See [scope and lifetime rules](../../../runtime/viewer.md#adjust-a-focused-controller).

## Port from an SDL polling provider

1. Keep `streaming_get_media_v1` and the existing controller contract. Set
   `base.size = sizeof(StreamingPadSnapshotSourceV1)`, set only
   `STREAMING_PAD_SNAPSHOT` and leave `base.controllers` null. This is an
   alternative layout. An old player must reject it.
2. Map one state per supplied snapshot in the same array order. Use
   `(slot, token)` only within the current activation. The array can be sparse
   in player indices and empty when the last device disconnects. Preserve
   physical controls if optional data is absent. Use `motion` and `fingers`
   masks to distinguish a valid zero from a missing reading.
3. Implement `feedback_at` only if you need to veto a proposed scalar effect.
   Return 1 to accept and 0 to suppress. You cannot create a command, alter its
   destination or prevent a stop. Raw HID, PCM endpoints, files and device
   handles remain private to the trusted application.
4. Inspect the static table without opening devices. In playback, the SDK
   serializes open, mapping, feedback and close on a dedicated thread. Copy
   only the values needed until the next call. A single pending sample
   replaces older samples. Each player has four pending effect slots. The
   viewer discards late results after 50 ms, on focus changes, and on device
   or approval changes. While waiting it sends neutral input after expiry.
   Disconnect and graph shortcuts remain local.

The trusted client uses a private per-application salt for controller
identities. Reordering can survive a change in enumeration order for distinct
serials. A device without a serial is identified by its reported path and
an ordinal for duplicate paths. Unplugging an anonymous twin does not
renumber a live sibling. After a restart two devices lacking both unique
serials and stable paths can only be distinguished by enumeration order.
The client denies persistent telemetry grants for missing or duplicate
serials. A new controller image or selection requires fresh consent. If
the saved approval changes while the mapper is active, reconnect to apply
the new layout.

With a paired launcher, the user can also open **Connected controllers**
in the native stream controls. The viewer can identify a visible controller
with a short local vibration. The user can share touch, motion and power
samples for one attachment, even when two devices have the same name and
neither reports a serial. This choice stays in memory and expires on
unplug, launcher disconnect or stream close. Changing the list while a
question is open invalidates the selection. Background input never includes
these samples. Temporary sharing leaves feedback decisions, waveform and
device-report permissions and saved profile entries unchanged.

The public data uses acceleration in m/s², angular velocity in degrees per
second and normalized touch coordinates and pressure. On Linux and Windows,
SDL2-compat can supply device-reported charge state and percentage from
the same open SDL3 joystick. Native SDL2 levels fall back to estimates of
5, 20, 50 or 90%. A percentage of 255 means unknown. Never interpret missing
power data as an empty battery. Check the power capability before reading it.

The trusted owner routes RGB feedback to the corresponding visible player.
The primary controller retains its negotiated DualSense speaker, waveform
and adaptive trigger backend with a mapper selected. No raw endpoint,
lightbar or trigger report enters the mapper.

Existing V1 and V2 tables can keep polling the virtual SDL mirror in a
worker. On Windows and Linux the worker supplies approved readings through
SDL2 queries on the controller callback thread. A details callback makes
touch and motion available. A battery callback makes power levels available.
The viewer checks the operation permission, focus and attachment approval
before sending data. SDL2 reports gyroscope readings in radians per second.
Enabling a sensor on the mirror changes only the worker's local interest.
Handle virtual controller removal and arrival when the set of available
sensors or touch surfaces changes. Reopen the device and query its
capabilities again. The controller table and library stay loaded.

For direct access to the same readings in SDK units, a provider can
export `streaming_pad_telemetry_v1`. When present it takes precedence over
the SDL2 sensor, touch and power queries. The worker
passes it only current approved snapshots just before `controllers()`, with
an empty update on focus loss or approval withdrawal. The values include
battery, sensor and touch data when the trusted SDL owner can read them, plus
capability bits. Buttons, axes and triggers stay on the virtual SDL mirror.
Gyroscope values use degrees per second. Sensor rate changes remain
controlled by trusted requests.
Legacy waveform and device-report callbacks are notifications only, limited
to a focused approved destination set. Raw HID output from a plugin is
unavailable. Older draft symbol names and process-global state shared with
another plugin require a port.

See [language-neutral mapping calls](../../../abi/native-pads.md) and
[qualification on Linux and Windows](../../../runtime/controller-snapshots.md).
