# Qt client adapter

A Qt 6 app can drive an SDK companion executable without linking a launcher or loading its QML. Build the [standalone companion](../../examples/client/) and point the adapter at its absolute path. Bundle the selected modules with that executable.

For qmake, include `client/qt/client.pri` from this SDK. It adds the headers to Qt's meta-object compiler and enables C++17, Core and Network. With Qt Gui it also builds the artwork adapter.

```cpp
#include <qt/client.h>

// Keep the bridge alive while the event loop runs.
StreamingQt::ClientBridge client(backendPath);
QObject::connect(&client, &StreamingQt::ClientBridge::snapshot,
                 [](QString name, QVariantList games, QString) {
                   // Display the validated library here.
                 });
client.run("ui-library-v3", pairedEndpoint, {});
```

The return value of `run` reports whether the command started. Wait for `done(bool)` before starting another command. Use `run("stream", pairedEndpoint, {appId})` after loading the matching library. The bridge supplies its identity and reports playback through `streamConnected`. The `plugins` and `calibration` properties expose the companion's plugin manager and calibration worker.

The app chooses storage. Pass an optional diagnostics directory as the second constructor argument to enable export. Override `libraryLoaded` to remember the validated `librarySnapshot()` and return a selected app ID. Override `restoreIdentity` to supply the previously saved identity for `restore-library`, and `saveCalibration` to persist a calibration profile. Without these overrides, restoring and saving fail closed. The `videoStarting`, `videoOutput`, and `videoFinished` signals support optional stream logs.

For an isolated launcher on Linux or Windows, bind the active scene with
`setLauncherBinding` and clear it when the window closes. The trusted app can
override `recordPresentation(endpoint)` to honor its own frame recording
preference. Recording is off by default. The SDK checks the preference for
each local stream and verified resume. Only the application’s absolute
diagnostics directory can be used. Keep the setting, path and export action
out of the scene protocol.

Use `StreamingQt::Artwork(backendPath, cacheDirectory)` from `<qt/artwork.h>` for validated thumbnails. For optional discovery, include `client/qt/discovery.pri`, set `MDNS_PREFIX` to an installed static qmdnsengine prefix or set `MDNS` and `MDNS_LIB` for a source build, and use `StreamingQt::Discovery(backendPath)` from `<qt/discovery.h>`. Treat candidates as suggestions until paired.

The [standalone Qt test](tests/test_adapter.cpp) doubles as a local companion fixture. In an empty build directory, run `qmake6 /path/to/sdk/client/qt/tests/adapter.pro && make && ./adapter`. It requires Qt Test and no display, real host or launcher.

When a trusted window successfully opens an external launcher, call
`client.setLauncherBinding(id)` with its validated public binding. Clear
it with `client.setLauncherBinding({})` when abandoning or replacing the
window. This allows related overlays to choose a matching theme during
playback. The adapter clears inherited selection hints, including on
non-stream commands. Keep the setter outside all scene interfaces.

## Local shader resources

For a selected standalone picture provider with `drawShaderResources`
and an existing device grant, the trusted settings window may offer a
file picker. Show the full binding and filenames before confirmation. A
resource gives the effect every byte in that file. An optional Linux
translator can also execute inside that worker. Use
`StreamingQt::DrawResources::select` with the absolute companion path,
binding, valid device assignments and local URLs from the user. Save a
nonempty result under `StreamingQt::DrawResources::key` in the local
`PermissionSettings`. Never accept a path or a receipt from a worker.
Remove the receipt on withdrawal or a change of the associated device
grant. The next stream will use the new selection. See the
[worker file contract](../../runtime/sandbox-providers.md#local-shader-files).

## In-stream controls

Install a `ViewerHost` on the trusted `ClientBridge` before launching playback.
Supply `ask` for confirmation and `dismiss` to close any outstanding prompt
or selection window. Set the optional `choose` callback to show
[`ViewerControl`](viewercontrols.h) rows in a native launcher window.
Return the selected row index and offset through `Selection`, or `(-1, -1)`
to cancel. Use `value()` and `allows()` for presentation. Keep these callbacks
and their data out of replaceable scenes. Let the user review the entire
question produced by the adapter before authorizing a change.

A `Controllers` row opens a second selection on the companion's private
channel. The controller list includes a local display name, player number,
power status and current sharing state. The adapter supplies an independent
confirmation for identifying a controller or starting or stopping sharing.
Display the full provider ID and binding in the confirmation. Selecting
a device never changes the saved controller layout. Keep the device rows
and the answer in the trusted launcher.

To offer per-game VRR, provide both `timing` and `save`. For the current
endpoint and game, return the effective six-field VRR profile including
the preferred timing values when disabled. Return an empty string when
the game is ineligible. Persist only the reviewed game patch. The adapter
and companion check the current ticket before reconnecting.

For V-Sync and bitrate changes, supply `video` and `save`. Return only
the current game's effective video fields, including the default `vsync`
and `kbps` when applicable. Return an empty object for any other game.
The adapter checks the active launch arguments and rechecks the profile
before saving a single field. A zero bitrate selects Automatic. If the
launcher calculates a rate, use `automaticRate` to resolve that selection
from the final mode and codec in kbps. This callback runs only when
there is no explicit rate. Returning zero retains the transport default.
See [trusted launcher controls](../../runtime/viewer.md#trusted-launcher-controls).

## Optional library view

Before running a command or loading a scene, trusted C++ code can call
`client.configureLibraryView({reviewPath, approvedReceipt, endpoint, hostIdHex, "42", "43"})`.
To combine up to eight distinct reviewed deployments, insert
`"and", secondReviewPath, secondApprovedReceipt` before the endpoint for
each additional worker. Each receives only the original selected titles
and temporary slots. The first changed title and first nonzero order win
independently in the listed order. Visibility requires agreement. A stale
title, incomplete reply or failed worker discards all edits.

Use a [reviewed display worker](../../groups/README.md#one-approved-application-call)
and an independently approved selection of 1–64 exact app IDs. The endpoint
and lowercase hex host identity must match the validated snapshot. All
selected IDs must be present. The worker learns those titles in selection
order each time that library is loaded or refreshed. A title can change
under an ID. Review the selection with that in mind. No scene can configure
or widen this permission. Service launches and automatic stream follow-up
checks omit the contribution.

On success, the `snapshot` signal adds an optional `libraryView` object to
each selected row with `alias` (nullable string), `order` (integer) and
`visible` (boolean). Treat the alias as plain text and mark it as contributed
beside the original name. Keep an unfiltered view available. Use the
original ID and source name when launching games or asking for approval.
`librarySnapshot()` always returns the authenticated originals. On
timeout, unavailability, rejection or an invalid response, the signal
contains those same originals. The five-second companion deadline includes
startup and teardown. The isolated worker call has a 750 ms reply deadline.

## Plugin management with an existing player

Include [`client/qt/plugins.pri`](plugins.pri) in a Qt 6 project. It needs only
Qt Core. Ship the SDK’s `streaming-client-plugin-manager` executable with the app and
pass its absolute path. The app keeps its own streaming loop.

```cpp
#include <qt/launcherplugins.h>

// Keep this object alive while the event loop runs.
StreamingQt::LauncherPlugins plugins(helperPath, {
    "org.example.viewer", "1.0.0", privateData, bundledPlugins});
QObject::connect(&plugins, &StreamingQt::LauncherPlugins::changed, [&plugins] {
    if (plugins.busy()) return; // progress
    if (!plugins.ok()) return;  // display plugins.message()
    // Read available(), installed(), settingsPages() and choices() here.
});
plugins.run("state");
```

Use the same application ID, semantic version and paths as the player. Supply
existing absolute directories for private data and trusted packaged providers.
Leave either path empty for its desktop default. The helper creates a separate
profile for each application ID under an explicit private data directory.

After a successful state read, call `plugins.run("install", {repo, id})` with a
row’s repository address and ID. Installed plugins start disabled. Enable one
with `plugins.run("enable", {id})`. Wait for each operation to finish before
starting the next. Use the settings page’s revision for `save-settings`. The
[standalone viewer](../../examples/plugin-only/) shows how the player can open
the selected providers for a new stream.

The [Qt Core test](tests/test_plugins.cpp) uses the actual helper, temporary
profiles and the offline collection. Run from the SDK root with a default Cargo
target directory, or substitute your helper path in the last command.

```sh
cargo build --manifest-path plugins/Cargo.toml --locked --bin streaming-client-plugin-manager
sdk="$PWD"
build=$(mktemp -d)
(cd "$build" && qmake6 "$sdk/client/qt/tests/plugins.pro" && make && \
    ./plugins "$sdk/plugins/target/debug/streaming-client-plugin-manager")
```

## Optional launcher components

Use `StreamingQt::loadLauncherUi(package, backendPath)` from `<qt/launcherscene.h>` once at startup. Pass the absolute trusted `core-plugins` directory containing a `launcher-ui/1` descriptor and its matching `.rcc`. When module updates are enabled the companion verifies a selected replacement. Without a companion the loader uses only the bundled scene. An empty URL means no usable package was loaded. Reserve `qrc:/Main.qml` for the selected package.

Include `client/qt/gamepad.pri` to add Qt gamepad navigation without the companion. `<qt/paddevices.h>` provides `StreamingQt::LauncherInput::PadDevices` and `PadRouter`. SDL3 is selected through pkg-config or the Windows `SDL3_DIR` kit. Windows can also use XInput. A launcher with its own input source can supply `Sample` values directly.

Poll while the launcher is active and pass the samples to `router.update(window, devices.samples(), true)`. The window's `routePadButton(family, button)` handles positional presses and may return a Qt key code or zero. When handing off to a viewer, call `router.update(window, {}, false)` and `devices.releaseForPlayback()`. The next poll reacquires devices. One poller owns SDL gamepad event delivery while active.

### Check the stock launcher workers

The isolated input role returns a permutation of ten actions. The UI role
returns the section, settings and window-mode tables. Qt keeps device
enumeration, raw reports, focus suppression, window ownership and key
delivery. A signed `client.launcher.input` native library cannot poll
devices in this mode. The equivalent configurable mapping comes from
`client.worker.launcher-input`. The isolated display consumer can also
render a separately approved `client.launcher.ui` scene.

From the SDK root, run the following against a trusted standalone companion
with the stock roles. The [test](tests/test-stock-launcher.py) runs linked
and isolated commands in a temporary profile. It drives every family and
button with synthetic samples, checks all 18 window choices offscreen and
exercises the local stream and public-protocol validators.

```sh
project="$PWD/client/qt/tests/stock_launcher.pro"
mkdir stock-launcher-build
(cd stock-launcher-build && qmake6 "$project" && make)
python3 -B client/qt/tests/test-stock-launcher.py /absolute/path/to/streaming-client \
    stock-launcher-build/stock-launcher
```

With OpenSSL on the path, add `--artifacts DIR` to test a local update and
rollback. Supply `client.worker.launcher-input--TARGET.bin` and
`client.worker.launcher-ui--TARGET.bin` from the release builder. The test
checks each role's signed selection and rejects the opposite role's image.
To build all applicable unsigned test images, run
`python3 -B sdk/client/qt/tests/build-stock.py DIR` from the Tsuki source
root with the SDK available at `sdk`. Use an empty private directory and
the release worker toolchain with dependencies cached locally. The builder
uses the release role specializations and emits package digests. Only the
test harness signs them, using an ephemeral key and local feed. The same
directory can serve `scripts/test-worker-updates.py` in Tsuki.
On Windows use the matching Qt build environment, `qmake`, `nmake release`
and `release\stock-launcher.exe`. The offscreen Qt test exercises a trusted
table consumer. Testing a separate QML scene requires a working sandboxed
display worker as well.

On Linux the [independent helper](tests/scene_helper.cpp) exercises the
same public validators inside Tsuki's QML worker. The scene uses its
own C++ helper to derive proposed arguments, labels and a filtered public
reply from synthetic data. It gets no broker grants. The test uses the
same library and RCC in both modes, then removes the selected helper and
requires the isolated scene to fail. It needs a regular Tsuki companion,
the matching launcher and the usual Linux scene sandbox dependencies.

```sh
project="$PWD/client/qt/tests/scene_helper.pro"
mkdir scene-helper-build
(cd scene-helper-build && qmake6 "$project" && make)
python3 -B client/qt/tests/test-scene-helper.py /path/to/streaming-client \
    /path/to/streaming-client-launcher scene-helper-build/libfixture-policy.so
```

### Launcher actions

`launcher-ui/1` scenes can detect `backend.actions?.version === 1`. The
[Qt adapter](launcheractions.h) queues one request at a time. A return value
of `true` means queued. Wait for `finished(action, ok, value)` before showing
success or submitting another change. A host can reject a request, lose the
current library or invalidate a device list while the prompt is open.

| Method | Scope and result |
| --- | --- |
| `loadStream(ep, app)` | Receives `profile` and `overrides`. An empty endpoint and app select the defaults. A saved endpoint with an empty app selects its PC profile. For a game, supply the exact ID from the current library. |
| `saveStream(ep, app, patch)`, `clearGame(ep, app)` | A save merges approved fields into a default or PC profile. A game save replaces its explicit overrides. Clear a game to inherit its PC profile. Read the returned values even after rejection. |
| `requestControllers()` | Action `controllers` returns up to 16 `controllers` rows with `id`, `family`, `visible`, `telemetry` and `telemetryAvailable`. Opaque IDs belong only to this activation and snapshot. |
| `saveControllers(rows)` | Send all IDs exactly once in desired order, with only `id`, `visible` and `telemetry`. Hidden or ineligible devices require `telemetry: false`. Replace the entire list with the receipt. Re-read after a disconnect, rejection or device change. |
| `wakePc(ep)` | Action `wake` asks the app to send one packet to a known PC. Success confirms local transmission. The MAC and destination stay in the app. |
| `renamePc(ep, label)`, `forgetPc(ep)`, `setAutoDiscovery(enabled)` | Edit the app's PC list and discovery preference. Forgetting an entry preserves pairing. |
| `setDirect(ep, app)`, `setHidden(ep, app, hidden)`, `setLaunchPreference(ep, enabled)` | The current authenticated library chooses the storage scope. An empty direct app removes the preference. |

**Wake availability.** Use `backend.lastInfo(ep).canWake` in isolated scenes.
The broker sends the availability flag through `SceneProtocol::publicPcInfo`.
For older scenes that test `lastInfo(ep).mac` for presence, `scenePcInfo`
adds the boolean `true` locally when wake is available and omits the field
otherwise. No network address crosses the bridge. The app still confirms
each request and rechecks the target and saved address before sending.

**Controller changes.** Tsuki sends `controllersChanged()` once when an
approved snapshot expires because a device connected or disconnected.
This includes the first attachment after an approved empty list. Discard
all rows and IDs. If the view is open, ask for a fresh snapshot with
`requestControllers()`. A new list always needs approval. Provide a manual
refresh action for earlier hosts or changes the navigation backend misses.
Do not poll, replay an edit, or assume a matching count means the same
controllers are connected.

The host checks the IDs already in its navigation samples before applying
visibility filters. It ignores button activity, enumeration order and
periods of suspended input. It clears stale aliases immediately, leaves
the current review unchanged and rejects stale saves. The payload-free
`launcher.controllersChanged/1` notification follows completion of any
pending launcher action. Revocation cancels queued notifications. This
signal grants no device details or automatic read permission.

Call `backend.run("test-network", savedEndpoint, [])` for the existing
connectivity check and listen for `message` and `done`. The app selects the
service. Do not pass a URL, a test server, command flags or a MAC. For example,
the following saves a game-specific frame rate using the current selection.

```qml
function setFrameRate(ep, appId) {
    const actions = backend.actions;
    return actions?.version === 1 && !actions.busy &&
           actions.saveStream(ep, appId, {video: {fps: 90, fpsPreset: "fixed"}});
}
```

[StreamSettings](streamsettings.h) validates a partial `video` object, a
six-field `vrr` string, and the boolean `overlay` and `grayscale` preferences.
Resolution includes both dimensions. Input options are nested under
`video.input`. Tracing, plugin configuration, storage paths, endpoint changes
and arbitrary process options have no representation here. Use the selected
profile and game overrides to derive launch choices such as automatic
bitrate. An app can override `ClientBridge::prepareStream` to enforce saved
game preferences on each start or reconnect.

**Host integration.** Instantiate one adapter per active scene, including
for linked execution. Supply a transport bound to that activation. It sends
`launcher.action/1` with `seq`, `action` and `body`, and accepts
`launcher.reply/1` with matching `seq` and `action`, `ok` and `value`.
Reject any caller-supplied identity. Authenticate the package and pipe,
validate all fields again in the host, obtain consent in host UI and recheck
the resource after approval. Tsuki caps request bodies at 8 KiB, limits
requests to 12 per second and revokes the broker on process loss. Its
approval timeout is 45 seconds and the controller command deadline is 10
seconds. The adapter expires unanswered requests after 65 seconds. The
scene can receive only approved projections through
[SceneProtocol](sceneprotocol.h). Keeping an application or companion out of
the worker also keeps its management and device privileges out of QML.

**Package settings.** A host can project public core pages and expose an
edit revision only for the packaged scene that owns its private pipe.
Tsuki keeps the existing `backend.plugins.run("save-settings", [id, revision, json])`
shape. The local adapter checks the page ID, then forwards only the revision
and full override object up to 8 KiB. The app chooses the owner, validates
the proposed values with `PluginWire::proposedConfig`, reviews the effect
with the user and calls the existing companion writer with the original
revision. A rejection, stale edit or timeout carries no permission to retry.
Use `backend.plugins.showSettings()` to ask for the host editor for other
pages. It keeps repository management and file access in trusted code.

### Signed launcher input

Pass the absolute companion path to `PadDevices devices(backend)` and use
`router.update(window, samples, enabled, devices.action())`. Read the samples
first so a failed poll can switch back to the bundled provider. Use the
default constructor for recovery tools that must start without a companion.

The companion resolves `client.launcher.input` through the
[SDK module store](../../modules/README.md). A native publisher controls
gamepad enumeration, family detection, stick thresholds and action mapping
through [launcher-input/1](launcher_input.h). The GUI owns focus, button edge
suppression, playback handoff, and key delivery. Never load a library path
from QML. Pin only a trusted native publisher in `STREAMING_MODULES`.
Missing, unverifiable, incompatible and failed providers fall back to built-in
controls. Restart the launcher to apply an update or rollback.

For local inspection, pass the current output of `ControllerPolicy::filter`
to `PadDevices::inspect`. The bundled SDL3 adapter reads the open handles
only. Keep the display name, battery, connection and product details in
trusted UI. The native input ABI and the launcher scene receive no extra
fields. Call `localShortcut` on each active poll. Start + Back + the west
face button requests controller inspection (`inspectorPressed`). Start +
Back + the north button requests local launcher tools. The application
decides which windows offer those actions. Held chords at attachment or
refocus and ambiguous chords with both face buttons have no effect.
On an explicit Identify action, pass the selected row and current filtered
samples to `identify`. Reopening a controller invalidates previous rows.
Call `stopIdentify` on dismissal, `suspend` on loss of input and
`releaseForPlayback` before handoff. The adapter also bounds a pulse to
200 ms. External input providers cannot supply local inspection handles.

Build the standalone library with the target launcher's Qt and SDL3 toolchain.
For Windows pass the same `SDL3_DIR` used for the launcher. For Linux, from
the SDK root, run the following with a fresh output directory.

```sh
project="$PWD/client/qt/launcher_input.pro"
mkdir launcher-input-build
(cd launcher-input-build && qmake6 "$project" && make)
STREAMING_CORE_SANDBOX=off python3 -B client/qt/tests/test-launcher-input.py /absolute/path/to/streaming-client
```

Use `modules/publish.py` with the resulting `libstreaming_launcher_input.so`,
module ID `client.launcher.input`, contract `launcher-input/1`, the exact target
reported by `modules list` and a version newer than the bundled version and
all previous releases. The test builds its own private feed and exercises
remapping, rollback, handoff, corruption and failed provider recovery.
