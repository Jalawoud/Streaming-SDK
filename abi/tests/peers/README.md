# Callback conformance

Run from the ABI checkout on Linux against a prebuilt all-feature SDK.

```sh
STREAMING_ABI_LIB_DIR="$PWD/target/debug" tests/peers/check.sh
```

Pass any subset of `c cpp rust jvm python go csharp apple` to select bindings.
The JVM group includes Java and Kotlin. The Apple group uses Swift and
GNUstep Objective-C. The toolchain setup matches
[`tools/check-bindings.sh`](../../tools/check-bindings.sh).

Each consumer opens the real endpoints and implements the peer using its
language binding. The discovery test compares the full Linux domain list,
every linked contract byte for byte and the complete constant key set. [The shared scenarios](scenarios.py) compare the order,
arguments and results of host calls, callbacks and a synchronous `hooks.next`
continuation. They check binary frames byte for byte and JSON objects by value.
The harness checks the exercised method names against the domain contracts.
It compiles nine [native media providers](../../src/native/) and one
[pacing policy](../../src/native/graph.c) once. After each consumer, it checks
their hashes, their manifests and the SDK hash. Every language tests provider
selection, single and stacked factories, focused input, controller feedback,
decoder packet maps, video filter scheduling, a renderer-free compositor,
audio and data output, host negotiation and stream callbacks. The host C
compiler supplies the expected table sizes. All bindings
deliver the same [session observations](../../native-observations.md), approve
one coded picture, and complete both binary and JSON proposals. The final
binary message counts events received on the opening thread.

The [pacing test](native_pacing.py) checks the fixed delay, graph points,
clock offsets, statistics and HUD. It draws the graph with peer label and line
callbacks. The separate native table test in [Rust](../../src/native/tests.rs)
exercises direct registration of a canvas pointer.

The fixtures use synthetic packets, PCM samples, text and USB/IP streams.
They check permission denial before desktop audio capture and use the peer
clipboard provider. No desktop clipboard, USB device, daemon or socket is
required. The scheduling probe accepts either availability result. It does
not adopt, hand off or raise priority or create a device. The Windows
desktop audio inspector, Direct3D compositor and macOS receiver are outside
this Linux suite.

Set `STREAMING_REPAIR_SCENARIO=1` to include the optional native repair
comparison. It requires CMake and development files for SDL2 and OpenGL.
