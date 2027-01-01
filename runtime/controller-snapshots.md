# Qualifying controller providers

Build against the same Streaming-SDK revision as Tsuki. Run these commands
from the SDK root with its normal native dependencies and the matching worker
runtime. The legacy output and independent hook tests use SDL 2.24 or newer
with virtual joysticks, including SDL2-compat. The full snapshot and layout
suite requires SDL2-compat backed by SDL3 and SDL3 development headers. Use a
disposable session with no physical gamepads. Keep the ignored tests serial
because they own the process's SDL and worker state.

## Independent viewer hooks

Run the approval checks and the virtual controller exercise on Linux or
Windows GNU. The latter compiles [Trim](../client/examples/controllers/trim/trim.c)
once, compares direct and User workers, then repeats with an independently
selected snapshot mapper. It requires a C11 compiler and SDL2 headers.

```sh
cargo test --locked --manifest-path runtime/Cargo.toml --lib viewer::controller:: \
  -- --include-ignored --test-threads=1 --nocapture
cargo test --locked --manifest-path runtime/Cargo.toml --lib input::sdl::snapshot::tests::cooperation:: \
  -- --ignored --test-threads=1 --nocapture
```

Two virtual twins supply different stick positions. Only the first
player contributes a coarse activity sample. The example proposes a
10% dead zone and 40% scalar output. The test checks the returned
stick values, both sets of virtual motor outputs and restoration
after revocation. It also denies an initial request and clears a
pending reading on focus loss. A separate test covers the stock SDL
owner with a single virtual pad. The cost test measures one local
observation and limit cycle with zero, one, four and sixteen active
subscriptions. It excludes hardware time and hook polling.

### Tsuki approval and revocation

Use a matching Tsuki checkout with this SDK at `Tsuki/sdk`. On Linux,
run the following from the SDK root. Substitute the actual path to
Tsuki. Qt 6 Test and qmake are required. The test uses two virtual
controllers, a disposable profile and the real launcher decision channel.

```sh
client=/absolute/path/to/client-checkout
probe="$(mktemp -d)"
cargo test --locked --manifest-path runtime/Cargo.toml --lib --no-run \
  --message-format=json-render-diagnostics > "$probe/build.jsonl"
export STREAMING_VIEWER_TEST_RUNTIME="$(python3 - "$probe/build.jsonl" <<'PY'
import json, sys
with open(sys.argv[1]) as lines:
    binary, = [m["executable"] for m in map(json.loads, lines)
               if m.get("reason") == "compiler-artifact" and m.get("executable")
               and m["profile"]["test"] and m["target"]["name"] == "streaming_client_runtime"]
print(binary)
PY
)"
cd "$probe"
qmake6 "$client/ui/windows/tests/controller_worker.pro" CONFIG+=release
make -j3
QT_QPA_PLATFORM=offscreen SDL_AUDIODRIVER=dummy SDL_VIDEODRIVER=dummy \
  SDL_JOYSTICK_HIDAPI=0 ./controller_worker -v1
```

For Windows, use the Windows GNU runtime test executable with UCRT64
GCC and the SDL libraries on its search path. Build the Qt test with the
installed Qt kit's qmake and matching build tool. Set the same environment
and run `controller_worker.exe -v1` from the Qt build output.

The Qt test checks the hook name, image digest prefix, scope and values
in five prompts, then sends keyboard decisions to Tsuki's confirmation
dialog offscreen. Compare the `test-effects trim` lines. Denial leaves
the first stick at 1,638 and motors at 1,000/2,000. Approval changes those
to 0 and 400/800. Revoking the viewer restores both values while the
worker is still running. The second controller keeps full strength.
These decisions are scripted. No human approval or physical motor
delivery is measured.

## Legacy controller output and payloads

Use the same platform prerequisites as the independent hook test. The
three controller checks in `runtime/tests/test-client-workers.py` run
in separate processes. Run the legacy case alone with

```sh
SDL_AUDIODRIVER=dummy SDL_VIDEODRIVER=dummy SDL_JOYSTICK_HIDAPI=0 \
  cargo test --locked --manifest-path runtime/Cargo.toml --lib \
  isolated_legacy_controller_output_and_payload -- --ignored --test-threads=1 --nocapture
```

The C fixture builds one `StreamingPadSourceV2` and one
`StreamingPadSourceExV2` provider. For each layout compare the direct and
User worker digests on the `legacy reset` lines. Two virtual SDL pads
record the requested motors on the first, triggers on the second and
zero output after reset. An axis change selects synthetic 63% then 29%
charge on the primary, with 87% on the second. The worker includes both
readings in the controller poll. Battery availability is a capability
bit, without a separate request per pad.

The provider verifies all waveform and report bytes and returns derived
values through its next controller sample. Expect a period of 8,000 µs
from a 125 Hz gyro request, a left actuator peak of 32,713 from 960
bytes of stereo PCM and a 15-bit report sum of 7,330 for 63 legacy
bytes or 3,565 for 1,061 typed bytes. The test checks the typed encoding,
record, offset, channels, rate and stride. It never sends these bytes
to a device or changes a sensor setting.

Virtual devices supply no serials. A test-only policy supplies identities
for the exact two live virtual attachments in a disposable profile.
The regular owner still validates the selected provider, grants, focus
and profile revision. Unapproved, partially approved, background and
revoked deliveries must leave callback counts unchanged. An altered
motor reply must leave virtual output unchanged. The trusted comparison
uses the same plugin image and checks positive effects only. Headless
Windows runs the comparison directly and verifies inspection rejection
in the SDL-free worker. No hardware results follow from this exercise.

## Linux

Enable the normal SDK User sandbox prerequisites including Bubblewrap and
user namespaces. The layout test also needs Python, Qt 6 Gui, pkg-config
and the built Tsuki backend. Point `player` to that executable.

```sh
export CARGO_TARGET_DIR="$(mktemp -d)"
cargo test --locked --manifest-path runtime/Cargo.toml --lib input:: \
  -- --include-ignored --test-threads=1 --nocapture
cargo test --locked --manifest-path abi/Cargo.toml --lib --no-default-features \
  --features client-managers native::media::pads::
cargo build --locked --manifest-path abi/Cargo.toml --lib --no-default-features \
  --features client,client-managers
python3 -B runtime/tests/test-controller-layout.py \
  "$CARGO_TARGET_DIR/debug/libstreaming_abi.so" "$player"
```

The runtime compiles the [assist provider](../client/examples/controllers/README.md)
once per test. Its mapping comparison invokes the same library natively and in
a User worker with one, two and sixteen snapshots. The tests cover swapped
slots, hidden twins, unplug and reattachment, stale effect decisions, focus
loss, revocation, a worker crash and recovery. The layout script uses a
temporary home, a copy of Tsuki, a C application running the SDK client
entry point and a Qt reader in separate processes. The C application owns
the two virtual pads. A separate process cannot see these virtual pads.

For a compatible packaged V1/V2 provider, set `STREAMING_TEST_PLUGINS` to
the output directory containing `controllers/core-plugins` with a single
selected controller source. The compatibility case expects the existing
multi-controller routing behavior and the published `streaming_*` symbols.

```sh
cargo test --locked --manifest-path runtime/Cargo.toml --lib \
  isolated_input_multiple_controllers -- --ignored --test-threads=1 --nocapture
```

## Windows

Use an MSYS2 UCRT64 shell with both SDL runtimes on PATH, GCC, the matching
Rust target and the normal SDK AppContainer prerequisites for worker tests.

```sh
cargo test --locked --manifest-path runtime/Cargo.toml --lib \
  input::sdl::snapshot:: -- --include-ignored --test-threads=1 --nocapture
```

On a noninteractive Windows station the worker runs without SDL imports.
The legacy test must observe a rejection at inspection. An interactive
desktop is required to exercise the legacy SDL mirror. Snapshot mapping
still uses the application-owned SDL devices on both kinds of station.

To isolate SDL driver behavior from the worker, build the virtual-only
probe. It disables physical Windows drivers and refuses unexpected devices.
It records output in two in-process virtual devices.

```sh
probe="$(mktemp -d)"
gcc -std=c11 -Wall -Wextra -Werror -shared runtime/src/input/sdl/snapshot/virtual.c \
  -lSDL3 -o "$probe/virtual-pads.dll"
gcc -std=c11 -Wall -Wextra -Werror runtime/tests/fixtures/sdl-controller-virtual.c \
  -lSDL2 -o "$probe/sdl-virtual.exe"
"$probe/sdl-virtual.exe" "$probe/virtual-pads.dll"
```

The following optional probes may run with hardware connected. They issue
read-only capability and power queries through the standard XInput path,
without collecting serials, enabling sensors or commanding motors. The
XInput battery probe reports its own results independently of SDL.

```sh
probe="$(mktemp -d)"
gcc -std=c11 -Wall -Wextra -Werror -DDIAG_SDL2 \
  runtime/tests/fixtures/sdl-controller-readonly.c -lSDL2 -o "$probe/read2.exe"
gcc -std=c11 -Wall -Wextra -Werror \
  runtime/tests/fixtures/sdl-controller-readonly.c -lSDL3 -o "$probe/read3.exe"
gcc -std=c11 -Wall -Wextra -Werror \
  runtime/tests/fixtures/xinput-power-readonly.c -lxinput1_4 -o "$probe/power.exe"
"$probe/read2.exe"
"$probe/read3.exe"
"$probe/power.exe"
```

## Reading results

* SDL virtual twins have no durable serial. They exercise live SDL touch,
  gyro, acceleration and actuator callbacks. The positive sensor test models
  an approval in the trusted test broker. Separate profile tests check the
  unique-serial rule and approval binding to the selected provider revision.
  Known battery levels in these automated tests are fixtures.
* The `controller RGB` lines compare Amaterasu's extended 0x5502 packet
  with the stock feedback callback. Both direct and isolated runs must show
  colors 0c2238 and 412b15 on separate virtual pads and reset both to zero.
  The hotplug test checks ordering, hidden devices, focus and stale output.
  RGB stays in the trusted owner. The mapper never receives lightbar commands.
* On Linux and Windows, the SDL2-compat power check requires an exact open
  joystick match with the already loaded SDL3 backend. An unavailable backend
  falls back to SDL2 levels. A reported unknown charge stays unknown. The
  `input::sdl::power::` tests use synthetic percentages and reject mismatched
  devices. A matching joystick alone does not establish a battery reading.
* The `controller dual` lines compare a dedicated C mapper on a virtual
  controller with two touch surfaces. A left-pad first finger and right-pad
  second finger have distinct coordinates and pressures. Both add buttons
  only while telemetry is authorized. Look for the same binary digest and
  button masks `1000,d000,1000,d000,9000,1000` in direct and User modes.
  This checks redaction with both contacts held and independent release.
* The `controller local` lines exercise feedback delivered to the primary
  controller. The assist mapper vetoes a pulse for a 7% battery fixture
  and rejects a stale association. A pair of virtual pads then checks
  that local motors reach only player one. A remote effect takes priority
  over subsequent local pulses. Focus loss stops the effect.
* The timing lines show warmed synchronous mapping costs and a separate
  latest-sample queue measurement with an active polling consumer. Caller
  CPU excludes the separate worker. The queue size excludes driver,
  thread-stack and worker allocations. Measure stream latency separately.
* For hardware qualification use two independently identifiable pads of
  the same model, with a known battery level, touch, gyro and motors.
  Approve the selected provider for just one pad. Check that its right-side
  touch adds A and that gyro affects aim with the left trigger held and
  motion requested by the host. Compare battery reports with the trusted
  device reading. Check feedback on each intended player only. Hide one
  pad, restart launcher and playback, then reconnect each pad and check the
  surviving player's controls and effects. Repeat after revocation. Record
  unknown power or an unsupported capability as a gap for that device.
