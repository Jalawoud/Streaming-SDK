# Luma monitor

This `video-render/1` example maps luma to grayscale. When the overlay is on, a green first row means the viewer supplied a decoder timestamp. Amber means the timestamp is unknown. A duplicate frame ID skips presentation. The renderer never receives an SDL window or a graphics device.

Build from the SDK root. Place the resulting library and `client/examples/render/video-render.pixels.json` in a disposable player's `core-plugins` directory. Select a single renderer.

```sh
cc -std=c11 -O2 -shared -fPIC -Iclient/include client/examples/render/pixels.c -o core.video-render.pixels.so
gcc -std=c11 -O2 -shared -static-libgcc -Iclient/include client/examples/render/pixels.c -o core.video-render.pixels.dll
```

The first command targets Linux. The second uses Windows GNU. Neither needs SDL development files. `tsuki plugins check-media` verifies admission. For an actual pixel check, set `SDL_VIDEODRIVER=dummy` in the test environment and run the following command. It builds this source once, sends the same inputs in trusted and isolated modes, and compares every RGB pixel through the trusted viewer's output surface.

```sh
cargo test --manifest-path runtime/Cargo.toml --locked --lib -- isolated_rgba_target --ignored --nocapture --test-threads=1
```

Require `STREAMING_RENDER_RGBA` in both table capabilities and the open flags. Fill the borrowed `StreamingRenderPixelsV1` buffer during `submit`. Its size and stride are fixed by the negotiated picture. A result of zero commits the image. One leaves the last image visible. Use a negative value for failure. The worker transmits pixels only for a committed image. Applications using the trusted native ABI can instead obtain the bytes with [`media.submit_rgba`](../../../abi/native.md#rendering).
