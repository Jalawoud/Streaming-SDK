# Draw on a stream

Build these examples from the SDK root. Use a disposable package directory
with the standalone executable or an application using the SDK runtime.
Keep the sandbox enabled. For a picture effect, start with the
[plan example](plan.c). For overlays or custom pixel callbacks, build a
plugin for the context the client supplies to that callback.

## Scale, deband and dither in the presenter

The [binding](video-draw.plan.json) declares `"effectPlan":true` and
claims `picture.effect` exclusively. Select it on its own or together with
layers and viewport plugins. If other effects are installed, select the
plan in the plugin manager. No graphics libraries are needed to build it.

```sh
mkdir -p package/core-plugins
cc -std=c11 -O2 -shared -fPIC -Iclient/include client/examples/draw/plan.c \
    -o package/core-plugins/core.video-draw.plan.so
cp client/examples/draw/video-draw.plan.json package/core-plugins/
```

On Windows, omit `-fPIC` and name the output `core.video-draw.plan.dll`.
Use the same binary for both execution modes on one platform. Keep an
independent library and ID for the plan, with no support or library alias.

1. Export a [StreamingDrawPlanV1](../../include/draw_provider.h) table
   with capability `STREAMING_DRAW_PLAN`. Its only callbacks are `open`,
   `close` and `plan`. Check for `STREAMING_DRAW_PLANNING` and a null
   device. Read effective settings during open.
2. Return a 16-byte record. Sharp bilinear refines the interpolation
   weights on enlarged axes. Debanding averages four neighbours and the
   centre only within an RGB threshold of 1–16 eight-bit codes. Ordered
   4×4 dithering has a span of 1 or 2 output codes. Zero selects ordinary
   linear sampling or disables the respective operation.
3. To accept approved changes during playback, list editable keys under
   `liveSettings` and export [streaming_apply_setting_v1](../../include/provider_settings.h).
   The control thread obtains a replacement plan in the same worker reply.
   Other settings take effect on the next open.

The viewer grants `video-draw/1 effect-plan`, retains the frame, selects
dimensions and precision and owns the fixed [sampling program](../../../modules/client/effect.glsl).
The SDK User worker receives no image, context, texture, window or device.
The client checks the claim, activation and permission when it uses the
cached record. Steady playback sends no frame requests to this provider.

Supported presenters include the SDK's SDL OpenGL stage (8-bit IYUV on
desktop GL 3.3, GL 2.1 and ES 3.0), Linux PyroWave Vulkan and Windows
DXGI D3D11. Software GL, Vulkan CPU devices and WARP provide software
results. The SDL software renderer skips the plan. A replacement renderer implements its
own sampling. Standalone SDK hosts can query the [C and language
bindings](../../../abi/native.md#rendering) before drawing the source.

## Combine independent sampling plans

The [cooperative bindings](cooperate/) each set `"effectPlan":true` and
`"claims":{"picture.effect":"stackable"}`. All effect claimants must opt
in. An exclusive plan or a legacy frame callback requires a selection.
Keep layers and viewports in their own bindings.

Start with the plan library above, then install this second library and
the two cooperative bindings. Use an empty example package to avoid
replacing an existing binding or reusing previously saved settings.

```sh
examples=client/examples/draw/cooperate
cc -std=c11 -O2 -shared -fPIC -Iclient/include "$examples/upscale.c" \
    -o package/core-plugins/core.video-draw.upscale.so
cp "$examples"/video-draw.*.json package/core-plugins/
```

The viewer takes the maximum of each field across current, approved
plans. The example combines `(sharp, 4, 0)` and `(linear, 8, 2)` into
`(sharp, 8, 2)` in one pass. Changing 8 to 2 leaves a threshold of 4
until the scaling provider stops. A zero contributes nothing. Package
order and duplicate proposals cannot amplify an effect. Each worker
keeps its own context and permission. There is no `streaming_support_v1`
handoff or per-frame exchange. A failed or revoked provider drops out
independently. Losing the presenter's sampling pass disables the group.

## Custom callbacks

| Target | Draw backend | Build settings |
| --- | --- | --- |
| Linux SDL2 | `STREAMING_DRAW_OPENGL`, desktop OpenGL 3.3+ | Link `-lGL` |
| macOS SDL2 | `STREAMING_DRAW_GL21`, OpenGL 2.1 with framebuffer objects | Use `-dynamiclib -framework OpenGL` and a `.dylib` filename |
| Android | `STREAMING_DRAW_GLES`, OpenGL ES 3.0+ | Use the NDK compiler for the app's ABI and link `-lGLESv3` |
| Windows | `STREAMING_DRAW_D3D11` | Link D3D11 and D3DCompiler |

An application providing a macOS core context can build these examples
with `-DSTREAMING_GL_CORE` for `STREAMING_DRAW_OPENGL`. Zoom and Pattern work without any
graphics API. For a Vulkan layer, see the [inset example](vulkan/README.md).

### Independent callbacks on Linux

A custom GL 2.1 or ES 3 presenter can select the matching draw backend
when opening an independent plugin. Build the same example with
`-DSTREAMING_GL21 -lGL` or `-DSTREAMING_GLES -lGLESv2` respectively.
These flags select a provider ABI. They do not change the presenter's
context. The regular Tsuki desktop GL presenter uses the first row above.

By default each isolated worker uses a private software Mesa context compatible
with GLSL 1.20 or ES 3.00. The worker runtime needs desktop GL 3.3
compatibility or ES 3.1 respectively. Only copied RGBA pixels cross
the callback boundary. A `video-source/1` worker can supply a texture in its
own context. The worker validates and reads the texture into top-down
RGBA8 and reuses an unchanged image by ID. With the explicit Linux or Windows
`STREAMING_DRAW_PIXELS` source backend, open receives a null device,
the worker creates no graphics context for this source and rejects texture results.
The desktop window, display server, host device
and all GL object names remain private. A missing profile or loader
fails the callback. It never activates an unrestricted provider.

For accelerated scaling, debanding and dithering, prefer an effect plan.
The presenter executes its own fixed shader without sending pixels to
a worker. Run `python3 modules/client/tests/effect-plan.py --callbacks`
from the SDK root with Linux SDL2, Mesa, GL, GLES and Vulkan development
files. The extra profile tests use offscreen Linux contexts. They do
not qualify sandbox enforcement on macOS or Android.

### Custom upscaling

Custom shaders work in the worker's own graphics context. Windows defaults
to D3D11 WARP and Linux to software Mesa. Request acceleration in the
trusted launcher for each draw library that needs a GPU. The SDK sets
`info->flags & STREAMING_DRAW_ACCELERATED` after opening a hardware GL
context or D3D11 device. Check the actual backend for shader support.
The dedicated [isolated effect worker](../../../runtime/sandbox-providers.md#detecting-isolation-and-pairing-a-frame-copy)
keeps `STREAMING_OPEN_ISOLATED` set, including for hardware draws. A package
must never infer isolation or driver access from its staged library name.
If the device is unavailable, the worker tries software rendering. A provider
that requires acceleration can decline the draw role. The presenter never
executes plugin-supplied shader code.

The [Linux sample](upscale/scale-luma.c) uses two bindings in one library.
The filter copies the original luma plane without resizing the decoder buffer.
The effect matches sequence and RTP and draws into the full presentation
target. Use `frame->width` and `frame->height` for the output and
`frame->picture.destination` for the visible image. This sample is grayscale
SDR with one pending picture. Real streams may need a bounded frame history.

```sh
mkdir -p package/core-plugins
cc -std=c11 -shared -fPIC -Iclient/include client/examples/draw/upscale/scale-luma.c \
  -lGL -o package/core-plugins/core.video-draw.scale-luma.so
cp client/examples/draw/upscale/*.json package/core-plugins/
```

Direct Linux clients can set
`STREAMING_DRAW_GPU=core.video-draw.scale-luma=0000:00:02.0` using their
GPU's PCI address. This gives that library and its same-worker companions
access to the selected render device and driver. The choice follows the
library ID across updates. Direct Windows clients use the value
`core.video-draw.example=hardware` with their library ID. Clear the setting
to return to software. Multiple choices use comma-separated assignments,
for example `core.video-draw.scale-luma=hardware,core.video-draw.menu=hardware`.
Each grants access only to its matching draw library and companion roles.
If a draw manifest names a different library, bind both IDs explicitly,
for example `core.video-draw.menu@core.controller-source.pad=hardware`.
Neither the bare draw ID nor the library ID grants access to this alias.
Changing the mapping requires a new choice. A controller, plan or private
hook in another worker retains its own permissions. Duplicate draw IDs,
wildcards and malformed lists disable the entire selection.

For a single current picture on the same adapter, look for
`shared GPU textures` in the log. The presenter allocates a dedicated
input and output per effect and replaces them on resize. The single-effect GL stage
captures into the shared input and composites the shared output directly.
D3D11 copies between the private backbuffer and dedicated GPU surfaces.
The Linux Vulkan presenter blits each way to convert between top-down
Vulkan and bottom-up GL and supports both RGBA8 and packed RGB10A2. This
requires external memory FD export and compatible blit formats. The worker
still receives a GL context. Only metadata crosses the draw channel per frame. A companion planar filter still transfers data.
Linux desktop GL requires RGBA8, GL 4.4, external memory FD import, and a
matching Vulkan 1.1 device with external memory FD export. Windows requires
matching adapter LUIDs and D3D11.1 shared NT handles with keyed mutexes.
The viewer never imports a worker-provided resource. Measure the whole path
at the intended resolution.

A visible layer can use its own dedicated RGBA texture on the same GPU.
Look for `shared overlay texture`. Desktop GL, D3D11 and Linux Vulkan can
sample that texture directly during composition. A Vulkan presenter reports
`direct Vulkan overlay sampling` when it first borrows the view. Its
compositor flips the GL row order in the shader and the presenter waits for
its own completion fence before returning the texture for another paint.
If the view is unavailable, the presenter can still blit into a private
target. No layer receives the backbuffer, another layer or the effect's
writable texture. Picture requests and
explicit sources use the existing checked image path. An effect and a layer
in one provider retain separate surfaces.

The pixel fallback transfers the visible rectangle with a one-texel sampling
border. Layers with a canvas of at least 1 MiB can use a separate pixel
buffer of up to 32 MiB, including a full 4K repaint. When the canvas grows,
the viewer can replace the buffer with a larger one. Larger updates and
systems without mapping support use the byte channel. Changing the clip can expose cached pixels even if
the layer returns zero. Hide the layer with a zero-sized area and repaint
on `frame->fresh`.

## Linux package

```sh
mkdir -p package/core-plugins
examples=client/examples/draw
for name in zoom warm vignette split cursor menu; do
    cc -std=c11 -O2 -shared -fPIC -Iclient/include "$examples/$name.c" -lGL \
        -o "package/core-plugins/core.video-draw.$name.so"
    cp "$examples/video-draw.$name.json" package/core-plugins/
done
cc -std=c11 -O2 -shared -fPIC -Iclient/include "$examples/pattern.c" \
    -o package/core-plugins/core.video-source.pattern.so
cp "$examples"/desktop-input.*.json "$examples"/video-source.pattern.json package/core-plugins/
```

Keep just the bindings and libraries you want. The split example uses the
pattern source, and the cursor and menu each use a matching desktop-input
binding in the same library. Use absolute mouse mode for the cursor. Press
F8 for the menu. Warm colours and Vignette both declare `picture.effect`
as stackable. Vignette can run alone, and its optional dependency on Warm
colours ensures that Warm colours runs first when both are installed. The
[draw header](../../include/draw_provider.h) describes callback lifetimes
and borrowed handles.

Existing callback tables keep their ABI. Software devices, unsupported sharing,
picture history, explicit inputs and chains retain bounded pixel transfer. A Vulkan-only callback expecting a borrowed device
cannot use that adapter. Migrate supported operations to a plan for the
GPU path. Plans cannot load a shader, reproduce an arbitrary vendor scaler
or grant direct hardware access. In trusted execution package code runs
in the application and has that application's privileges.

## Verification

From the SDK root, with the native runtime dependencies and SDK User
isolation available, run these headless checks. Linux needs the bundled
PyroWave sources, qmake6, glslangValidator, Vulkan 1.3, desktop GL and
Mesa for the isolated diagnostic layer. The Windows test uses native
GNU tools, D3D11 and AppContainer.

```sh
python3 modules/client/tests/effect-plan.py
python3 modules/client/tests/effect-plan.py --software
```

The default requires physical graphics. On Linux, override
`__EGL_VENDOR_LIBRARY_FILENAMES` and `VK_DRIVER_FILES` in the software
run if the Mesa and Lavapipe manifests live elsewhere. Add `--legacy`
on Linux to measure a different, full-picture Warm operation as a
transport comparison. The GL test compares identical binaries and images,
alternates the trusted and isolated batches, counts worker bytes, and
prints times and separate descendant RSS samples. The cooperative
example also checks both initialization orders, grant denial, independent
revocation and live changes. Timings include
synchronization and exclude physical display latency. The Vulkan worker
test uses an extra diagnostic layer to read
RGB10 samples. Only that test observer transfers image data for the plan.

### Callback, source and history checks

Add `--callbacks` to either command to exercise independent image callbacks
and compare stock renderer and decoder policy decisions. The source test
checks every pixel of padded RGBA and BGRA rows, then tests a repeated
picture ID and grant revocation. Generated pictures must leave the previous
stream frame intact. A reset must clear that history.

On Linux, the OpenGL compositor checks overlapping cursor, back and input
layers. A second fixture swaps the halves of a 10-bit PQ picture using
the [same library](../../../runtime/native/tests/draw_vulkan_halves.c)
in both modes. Trusted code records Vulkan copies on the borrowed command
buffer. The isolated callback uses its own software OpenGL context and
receives a copy of the picture. A separate diagnostic worker checks the
result. This callback transfers pixels in both directions.

On Windows the test requires the selected hardware driver or WARP. It
checks offscreen D3D11 composition with the trusted callback. On a
noninteractive window station, the isolated dispatcher accepts the same
library's CPU source and refuses its graphics callback during inspection.
An interactive dispatcher must complete the worker pixel checks as well.
Neither path creates a display window or switches stations.

For a full Windows comparison run both commands in a signed-in desktop session.
Check for the isolated backend 7 padded-row result and the independent backend 1
texture readback in each run. The plugin creates a private texture on WARP.
The viewer validates every copied texel on the selected adapter. A headless
preflight refusal only verifies the CPU path.

```powershell
python.exe -B modules/client/tests/effect-plan.py --callbacks --decode
python.exe -B modules/client/tests/effect-plan.py --callbacks --decode --software
```

### Windows migration from decoded video to cooperative plans

Run the native Windows GNU tests from the SDK root. The first command
requires D3D11VA and hardware D3D11. The second explicitly selects
software decoding and WARP.

```powershell
python.exe -B modules/client/tests/effect-plan.py --decode
python.exe -B modules/client/tests/effect-plan.py --decode --software
```

The [test](../../../runtime/src/video/decoder_policy/tests/migration.rs)
builds the [decoder policy](../decoder/README.md) and both drawing packages
once, then uses those DLLs in trusted and SDK User AppContainer modes.
The viewer decodes the first 4K H.264 fixture frame and checks the full
planar result against software decoding. It converts a 640×360 region of
the test pattern to RGBA and draws it at 1280×720 using the production
D3D11 sampling program. The test changes dithering live, revokes the
scaler, then revokes the finishing plan and checks the original pixels
return. Revoking the decoder policy prevents another decode.

Only the viewer sees frame bytes, textures or device pointers. This
offscreen test includes a CPU download, conversion, upload and diagnostic
readback. It does not measure a live swap chain or a zero-copy path.

### Standalone Windows shader

For a standalone Windows shader check, use a disposable build directory
for the executable and run both modes.

```sh
cc -std=c11 -O1 -Wall -Wextra -Werror -DSTREAMING_EFFECT_TEST_MAIN \
    -Iclient/include runtime/native/tests/dxgi_effect.c -o dxgi_effect.exe \
    -ld3d11 -ld3dcompiler_47 -ldxguid -lm
./dxgi_effect.exe
./dxgi_effect.exe --warp
```

Run `sh client/test-headers.sh --draw` with `CC` and `CXX` set to the target
compilers to check the public interfaces and examples. On Linux with SDL2,
pkg-config and Mesa, run the classic callback checks offscreen.

```sh
sh modules/client/tests/draw-gl.sh gl
sh modules/client/tests/draw-gl.sh gl21
sh modules/client/tests/draw-gl.sh gles
```
