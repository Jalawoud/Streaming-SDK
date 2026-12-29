# Independent viewer packages

Build on Linux from the SDK root with a C11 compiler.

```sh
sh client/examples/viewer/build.sh /tmp/viewer-packages
```

On Windows with MinGW GCC, run these commands from the SDK root in an MSYS shell.

```sh
src=client/examples/viewer
for name in controls meter beacon palette quiet center; do
  case $name in
    controls) role=desktop-input;;
    meter|beacon|palette) role=video-filter;;
    quiet|center) role=session-hooks;;
  esac
  out=/tmp/viewer-packages/$name/core-plugins
  mkdir -p "$out"
  cp "$src/$name"/*.json "$out/"
  gcc -std=c11 -O2 -Wall -Wextra -Werror -shared -Iclient/include \
    "$src/$name/$name.c" -o "$out/core.$role.$name.dll"
done
```

Each output directory has its own `core-plugins` folder. Stage one package or a pair in a
test profile. Enable the matching media, session-hook and client-protocol roles for each
package in a launcher with a trusted [review dialog](../../../runtime/viewer.md).
Use a disposable game for the remote-end demonstration.

## Quiet and Center

Enable local GameStream playback. Each example has a separate session hook and matching
client protocol. No custom audio output is needed.

* **Quiet** asks to read short samples of decoded game audio and adjust the mix. When
  an observed peak exceeds 16,000, it proposes half gain and an absolute ceiling of
  12,000 for future blocks. A peak below 8,000 restores its neutral plan. It cannot
  anticipate the initial loud sound. Its short snapshots can miss transients.
* **Center** requests only mix control and folds stereo to mono. It receives no audio
  data. A later cancellation of Quiet leaves Center's contribution active.

Try each by itself and then both together. Approval order determines the order of the
transforms. Closing the viewer ends both grants without changing the system mixer.
See [decoded audio](../../../runtime/viewer.md#process-decoded-game-audio) for the
scope and callback limits.

## Controls and Meter

* **Meter** draws a small luma overlay with one pixel per millisecond. The first bar
  measures arrival RTT. The second and third use optional pacing buffer and queued
  audio observations. They disappear independently when measurements age out.
  Toggle the viewer statistics shortcut to show or hide all three. A typed brightness
  field can be adjusted while this filter is open.
* **Controls** accepts focused function keys. F6 proposes saving statistics enabled.
  F7 proposes saving 23.5 Mbps and reconnecting. F8 requests the next visibility state
  using the latest revision. F9 requests local disconnect. F10 requests ending the
  remote game. F11 changes the optional filter brightness only if exactly one eligible
  provider has published that field. The host confirms each sensitive action.

## Palette and Beacon

Use a separate test profile for this pair. Both filters opt into the host's existing
stackable filter chain. Meter uses the ordinary exclusive slot.

* **Beacon** draws a dot at the center of each picture. Approve its menu contribution and
  action receipt to publish a “Toggle dot” row. Its local ID stays in the contributor.
* **Palette** displays elapsed playback seconds in the upper left. Approve reading menu rows
  and requesting activation to show available labels. The example font uses uppercase and
  replaces unsupported characters with a question mark. When the focused viewer shows
  several rows, F4 cycles them. F5 proposes the displayed action. Confirm the actual label,
  requesting hook and receiving hook in the trusted dialog. The dot disappears on the next
  successful delivery. Beacon withdraws its row for two seconds, then offers it again.
  Declining leaves the dot unchanged.

Removing Beacon leaves the elapsed clock. Removing Palette leaves the center dot.
There is no fixed key mapping in the SDK. Only Palette's own selected mapper claims
these focused keys. The example consumes neither selection key without applicable rows.

The packages do not link to one another. The playback host routes approved selections.
The tiny JSON reader accepts the host's compact version 1 responses and copies any data
needed after the callback. It is intentionally limited to this demonstration.

Run the Linux or Windows GNU same-binary regression with the following command. It uses temporary folders,
synthetic keyboard inputs, generated frames and a simulated review decision.

```sh
cargo test --manifest-path runtime/Cargo.toml --lib isolated_viewer_menu_and_meter_same_binary -- --ignored --test-threads=1
```
