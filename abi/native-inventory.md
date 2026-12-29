# Native C inventory

Use the [inventory checker](tools/native_inventory.py) to compare the SDK's public C
headers with the [common C API](include/streaming_sdk.h) and [operation catalog](catalog.md).
Run from the SDK root on Linux with Python 3, Clang and the Vulkan development headers.
Set `CLANG` or pass `--clang` to select another Clang executable.

```sh
python3 -B abi/tools/native_inventory.py --check
python3 -B abi/tools/native_inventory.py --json > native-inventory.json
```

Clang parses the C11 declarations twice, with `_WIN32` undefined and defined.
These are source checks on the same host. Windows linking and runtime behavior
require separate tests. The JSON output includes the scanned headers, counts,
platforms, signatures, classifications and reviewed routes.

## What is covered

The checker scans every `.h` under [client/include](../client/include),
[host/portable/include](../host/portable/include),
[host-plugins/capi/include](../host-plugins/capi/include) and
[groups/adapter/include](../groups/adapter/include), including nested directories.
It also scans the standalone launcher input, input policy, HUD and desktop input
headers listed in `MODULE_HEADERS`. The 28 headers contain 92 application
functions across both platform branches. Each branch exposes 91.
Windows uses `streaming_draw_d3d11` and other targets use
`streaming_draw_sdl`.

| Reviewed table | Entries | Scope |
| --- | ---: | --- |
| [Functions](parity/native-c/functions.tsv) | 92 | Portable host, plugin managers, compositor, timing, input, HUD and stream compatibility |
| [Helpers](parity/native-c/helpers.tsv) | 28 | Header-only calculations, feature checks and lookups |
| [Callback fields](parity/native-c/callbacks.tsv) | 129 | Public function pointers, including provider extensions, peer calls and stream I/O |
| [Callback types](parity/native-c/callback_types.tsv) | 28 | Named callback signatures, including optional settings and timing hooks |
| [Explicit exceptions](parity/native-c/exceptions.tsv) | 10 | Five provider declarations, four runtime-only callbacks and one retired field |

Callback fields and named types are tracked separately from application calls.
For example, a single [stream provider](../client/include/stream_provider.h)
can call several peer methods during one pump. The [native endpoint](native.md)
keeps the private authorization handoff inside negotiation. Pacing, session
hooks, data output, controller telemetry, video layers and repair have typed
routes alongside scoped native views. Actual native objects such as a Vulkan
device or a linked provider's getter still require a trusted owner and a
[resource registration](include/streaming_resources.h).

The [manager endpoint](managers.md) uses a separate stream endpoint for each
open operation when sharing registered definitions. [Portable host](portable.md)
calls report startup rollback and cleanup separately. [Transport](transport.md)
exposes borrowed and copied frame delivery. The common API writes synchronous
results and diagnostics to caller callbacks, so bindings copy any output they
need to keep. This replaces the legacy reply allocation and thread-local
error accessors.

## Boundaries

- `streaming_get_media_v1` is supplied by a provider and called by the trusted loader.
  `StreamingGetApiV1` and `StreamingBindApisV1` describe plugin-defined exports. The
  `native.find_api` helper searches an existing import array. It does not
  discover or load dependencies.
- `StreamingRepairFrameV1.draw_next` is reserved to preserve the old layout. The
  [repair contract](../client/include/repair_provider.h) retires that callback.
- `StreamingPeerQueryV1` and `streaming_peer_query_v1` belong to the
  [peer library loader](../groups/adapter/include/streaming_peer.h).
  The four connected-transport callbacks in
  [stream_provider.h](../client/include/stream_provider.h) require an explicit
  runtime resolver. The common ABI manager cannot approve network access.
  The [sandbox review](../docs/sandbox/README.md) tracks all of these exceptions.
- The [streaming forwarding header](../runtime/streaming/include/stream_compat.h)
  includes the public client header and contributes no additional declarations.
  Private runtime, JNI, platform bootstrap and implementation symbols are
  outside these public header roots. System headers and Vulkan declarations
  supply types only. The ABI umbrella provides the common destination symbols.
- This check establishes declaration and route coverage. It cannot establish
  callback behavior, struct offsets, hardware availability or support in a
  particular build. Use the [binding tests](tools/check-bindings.sh) and
  domain fixtures for behavioral verification.

## Reviewing changes

Each TSV row has seven fields in order. They are the SDK-relative header,
symbol or `Type.field`, platform (`both`, `windows` or `nonwindows`), Clang
type spelling, adaptation strategy, comma-separated destinations and review
note. A destination is a common C function or a fully qualified catalog
operation. The catalog includes `@open` for endpoint construction and
`@share.NAME` for service exports.

The check rejects missing, stale or duplicate mappings, changed signatures,
platform changes and unknown destinations. Update the implementation and
its contract before adding a mapping. Use `direct` for a single operation,
`adapter` for a conversion or sequence, `callback` for synchronous dispatch,
`resource` for registered native state and `lifecycle` for ownership changes.
Only the reviewed exceptions in the checker may use `-` as their destination.
