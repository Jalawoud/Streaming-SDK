# Streaming client SDK

See [cooperative hooks](../cooperative.md) for filters, observers, constraints and plugin-owned APIs.

Start with the [common C API and language bindings](../abi/README.md). Choose the features you need when building `streaming-abi`. Call `domains` on a `bridge` endpoint to see which components the loaded library includes.

| Application | Features with `--no-default-features` | Entry point |
| --- | --- | --- |
| Keep your own playback loop | `client-managers` | [Plugin management](../plugins/README.md), [client negotiation](../abi/negotiation.md) and [native providers](../abi/native.md) |
| Let the SDK run playback | `client` | [Client API](../abi/client.md) and [standalone player](../examples/client/README.md) |
| Wrap a presenter or read timing data | `client-api` | [Viewer hooks and timing](../abi/viewer.md) and [presentation diagnostics](../runtime/presentation-timing.md) |

Use the [transport operations](../abi/transport.md) to handle video packets and controller messages in your own streaming loop. See the [catalog](../abi/catalog.md) for method names and payload formats.

The [native headers](include) describe the versioned C interfaces for trusted providers. Keep the ABI version, structure sizes, lifetime rules and operation IDs in the headers. The runtime loads native providers with the privileges of the viewer.

Linux local `video-filter/1` libraries can opt into [sampled PyroWave overlays](../runtime/sandbox-providers.md#sampled-overlays-on-linux-pyrowave) using [sampled_overlay.h](include/sampled_overlay.h). Only the restricted worker loads a local library.

See [plugin dependencies and authority](../plugins.md) for GitHub sources, public APIs, operation claims and release locks.

## Build a filter

From the Streaming SDK root on Linux, build the [levels filter](examples/levels.c) and copy its [binding](examples/video-filter.json) alongside it.

```sh
mkdir -p package/core-plugins
cc -std=c11 -shared -fPIC -O2 -Iclient/include client/examples/levels.c \
  -o package/core-plugins/core.video-filter.levels.so
cp client/examples/video-filter.json package/core-plugins/
```

Check the packaged provider with the plugin manager. This command loads the native library and checks its ABI without opening a stream.

```sh
cargo build --manifest-path plugins/Cargo.toml --workspace --locked
plugins/target/debug/streaming-client-plugin-manager --app-id org.example.viewer \
  --app-version 1.0.0 --bundled-plugins "$PWD/package/core-plugins" plugins check-media
```

See [package selection and lifecycle](https://github.com/Nonary/Tsuki/blob/main/docs/core-plugins.md), [draw examples](examples/draw), [pacing](examples/pacing) and [stream providers](../runtime/stream-providers.md). The optional receiver functions in `stream_compat.h` are implemented by the [streaming-compat library](../runtime/streaming).

## Protocol and plugin settings

An application can ship a [client-protocol binding](examples/providers/client-protocol.json) and [declarations](examples/providers/core.client-protocol.example.json). Use the [standalone Python settings client](examples/providers/settings.py) with the SDK companion to read settings or submit an edit with its current revision. The settings client accepts the full player companion or the standalone helper. To edit the filter above, run

```sh
python3 client/examples/providers/settings.py plugins/target/debug/streaming-client-plugin-manager \
  core.video-filter.levels --app-id org.example.viewer --app-version 1.0.0 \
  --bundled-plugins "$PWD/package/core-plugins" --set strength=10
```

## Rust and QML

Use the [Rust binding](../abi/bindings/rust/README.md) with a shared library or [embed the C symbols](../runtime/README.md#embed-the-player) as the standalone player does. Import `PresentHook`, `Submission` and `with_present_hook` from `streaming_sdk::presentation`. The [presentation callback](../abi/include/streaming_present.h) runs on the calling thread and can forward a borrowed frame once. Find `StatsLayout` and `TimingSnapshot` in `streaming_sdk::presentation::timing_feed`.

See the [Qt client adapters](qt/README.md) for discovery, libraries and backend processes. Import `Streaming.Ui 1.0 as Ui` in Qt Quick. Set the QML import path to `client/qml` for source previews. Embed [elements.qrc](qml/elements.qrc) in the launcher, so packaged scenes can use the same controls. See the [gallery](https://github.com/Nonary/Tsuki/tree/main/examples/providers/gallery).
