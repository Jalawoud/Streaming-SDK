# Observe selected media in a Streaming host

For an independent library, start with [isolated media copies](isolated-media.md).
The same portable v1 callback receives bounded copies in a separate worker.
The API below is the explicitly trusted, synchronous alternative.

Use [Observers](src/media.rs) to give a trusted native plugin read-only access to specific media sources. Each source is off by default. Registering a session listener does not enable these callbacks.

```rust
use streaming_portable_session::{bindings::{Host, TrustedLibrary}, media::Observers};

// The host verifies the installation and chooses a logger for this plugin.
let observers = Observers::new(move || {
    // SAFETY: the host protects and trusts the installed v1 implementation.
    Host::load_trusted(unsafe { TrustedLibrary::new(&approved_path) })
})
    .with_logger(&plugin_logger)
    .coded_video()
    .opus();
let pairing = pairing.with_stream_hooks(observers);
```

The factory creates a fresh instance for each enabled source when its provider opens. Each source has an independent owner thread for startup and retirement. Raw and coded factories can run concurrently. A provider reopen gets a new instance. An embedded Rust plugin can use `Host::attach` in the same factory. Export the [C observation callback](../include/streaming_portable.h) or implement Rust `Plugin::observe` and set `OBSERVE_MEDIA` to `true`.

| Grant | Borrowed input | Timing |
| --- | --- | --- |
| `raw_video()` | Encoder input before inner hooks. Use the frame's own dimensions, strides and format. | Original frame sequence and timestamp |
| `coded_video()` | Each returned access unit before packetization, including keyframe and reference invalidation flags. The host must bind the negotiated codec to the encoder. | Access unit sequence and timestamp |
| `opus()` | Encoded desktop audio when enabled for this stream. | Source sequence. A zero timestamp means unavailable. |

## Lifetime and failure handling

The observation callback runs synchronously on the provider thread. Finish every read before returning. Never retain a pointer, close a borrowed descriptor, modify media or leave work queued against a surface. Keep creation, observation and cleanup bounded. A blocked native callback can stall that provider. These callbacks run with the process's privileges.

CPU planes borrow the original storage including stride padding between rows. Each view stops after the final active byte. DMA-BUF planes retain their fourcc, modifier, offset, pitch and optional acquire fence. Honor the modifier and wait for a supplied fence before accessing pixels. Ready D3D11 surfaces include their subresource index. Core Video uses a ready pixel buffer. A D3D11 resource requiring a keyed mutex or a shared fence cannot be observed through this version.

An invalid layout, unavailable capability, failed callback or unexplained outcome disables only that observation until its provider reopens. Warnings retain the audit receipt when available. A degraded or fallback acknowledgement remains active. The original frame, packet, error or idle result and the provider's decision continue through the normal hook chain.

The host waits up to 250 ms per source for startup. The raw and coded waits overlap. A late instance receives no media and its owner releases it even if the original provider is already gone.

When the provider scope ends, it dispatches each release to that source's owner without waiting. A stalled destroy cannot hold up another release or a replacement provider. The host warns through the plugin logger if release is still unconfirmed after 250 ms. A late cleanup failure retains its own audit receipt. A blocked native call keeps its instance and library alive until it returns.

## Verify the adapter

Run from the SDK root on Linux.

```sh
cd host
fixture="$(mktemp -d)/media.so"
cc -std=c11 -O2 -shared -fPIC -Iportable/include portable/tests/media_plugin.c -o "$fixture"
STREAMING_TEST_PORTABLE_MEDIA="$fixture" cargo test --offline --locked \
  -p streaming-portable-session --features media-worker --test media -- --include-ignored
```

The [tests](tests/media.rs) compare backing addresses, provider decisions, cancellation, slow startup, independent retirement and recovery. The C fixture issues its first-sample receipt independently for each grant. Native descriptor tests use simulated handles and do not qualify physical GPU import.
