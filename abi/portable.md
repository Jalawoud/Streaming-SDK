# Portable v1 plugins

For isolated deployment use [signed session workers](../host/portable/session/isolated-session.md) or [approved media copies](../host/portable/session/isolated-media.md).

The `portable` domain owns one [portable plugin](../host/portable/include/streaming_portable.h).
Use [session](session.md) for supervised session policy, plan merging and transforms.
Native code runs with the process's authority. Bind only trusted code and resources.
The embedding host binds plugin identity, authorizes every operation, and closes
the endpoint on revocation. Only the host may refuse or end a stream.

## Open and start

Open with a peer for an attached plugin or for host services. The optional
grant lists default to empty. For example, this host permits one plugin method,
one host service and two observation kinds.

```json
{"invoke":[{"interface":"example.session","major":1,"operation":"phase"}],
 "services":[{"interface":"host.settings","major":1,"operation":"get"}],
 "observe":["raw","video"]}
```

Select one startup operation. `abi_version` accepts empty input and returns
the portable ABI number. `status_message` maps a JSON integer to UTF-8 text.

| Operation | Input |
| --- | --- |
| `attach` | Empty. Installs the peer as a plugin through `vs_attach`. |
| `attach_table` | JSON string naming a `portable.table` slot. Attach a trusted native table with its exact installed callbacks. |
| `create` | JSON string naming a `portable.factory` slot. Register the address of an immutable, aligned `vs_entry_fn` variable, with length `sizeof(vs_entry_fn)`. The trusted factory must create a fresh v1 instance on success. |
| `load` | JSON string naming a `portable.library` slot. The registration points to immutable UTF-8 bytes of an absolute path without a trailing NUL. Use an operator-approved, write-protected image and dependencies. |

For `attach_table`, register a writable pointer slot such as
`vs_plugin *entry = &table`. Supply `&entry` and `sizeof entry`, aligned for
atomic pointer access. The pointed-to table must be readable and initialized
for the v1 layout or the supported session prefix. Reserve the context for
this transfer only. Never register another copy of the same instance. The
owner must leave the slot and table untouched while registered or retained.
The SDK atomically claims the slot and restores it on rejection. Success
leaves it null, with the host solely responsible for invoking the supplied
destructor. See the [C test](src/portable/conformance.c).

Use [streaming_bind_v1](include/streaming_resources.h) before any native startup.
A trusted registration vouches for code, constructors, dependencies and ABI
safety. Prevent replacement between approval and use. No path or pointer is
accepted from the operation payload. The SDK retains the owner through plugin
destruction, even if the slot is unbound. Loaded images stay resident for the
lifetime of the process.

Startup returns a decision in `result` and any cleanup warning from a rejected
table in `rollback`. Retry a failed startup on the same endpoint. A successful
startup returns the same flags available later from `capabilities` with empty
input. Presence of a callback grants no authority.

```json
{"result":{"action":"fulfilled","value":{"prepare":true,"event":true,
 "invoke":true,"observe":false}},"rollback":null}
```

## Operation decisions

Always inspect the decision, even on transport success. Attached peers return
the same JSON shape. A changed outcome carries a reason and effect of 1–255
log-safe UTF-8 bytes each and may include a host audit ID. The SDK checks
the outcome and output through the v1 runtime. Missing or contradictory
replies fail the operation. A dropped diagnostic cannot erase the decision.

```json
{"action":"fulfilled","value":{"rumble_percent":0,"invert_right_y":false}}
```

```json
{"action":"fallback","value":{},"diagnostic":{"reason":"Encoder busy",
 "effect":"Keep host selection","audit_id":42}}
```

```json
{"action":"failure","status":9,"diagnostic":{"reason":"Permission revoked",
 "effect":"No setting changed","audit_id":74}}
```

`degraded` uses the same fields as `fallback`. Only `failure` has a nonzero
portable status and omits `value`. A successful event, observation or close
returns `"value":null`. Call `close` with empty input to receive the cleanup
decision, then close the ABI endpoint. Cleanup consumes the plugin once,
including on failure. Implicit endpoint close attempts any remaining cleanup.

## Callbacks and methods

* `prepare` accepts `{"stream":StreamInfo,"services":false}`, where
  [StreamInfo](session.md#listener-calls) describes the negotiated generation.
  The attached peer receives `portable.prepare`. Its value is a [stream plan](../host/src/session.rs).
  Omitted preferences leave host choices intact. Explicit zero and false survive.
* `event` adds the numeric `phase` from `VS_PREPARING` through `VS_APP_RETIRING`.
  The peer receives `portable.event`. Both phase and stream belong to this call.
* `invoke` requires an exact `invoke` grant. The attached peer receives
  `portable.invoke`. Requests and replies use the binary framing below.
* `close` invokes `portable.close` with empty input.

For `prepare` or `event`, explicitly set `services` to true to lend the configured
methods for that callback. Peers see the actual availability in `services`.
An attached plugin calls `streaming_service_v1` with method `portable.invoke`.
A linked or loaded plugin invokes the ordinary v1 service table. Both reach
`portable.service` on the host peer only after an exact grant check. A peer handling
both roles must accept this nested call. No reverse call is available during
`portable.service`, on another thread or after the outer callback returns.

A method request is one compact JSON line, an LF byte, then up to 1 MiB of
binary input. Supply a reply capacity from 0 through 1048576. For example,

```json
{"interface":"example.session","major":1,"operation":"phase","capacity":1}
```

A method reply is one decision line, LF, then exactly the number of bytes in
the success value. For an empty reply use `{"action":"fulfilled","value":0}`
and LF. Failure returns no bytes after LF. The SDK never retries a call to resize
the output. All binary metadata lines are limited to 8192 bytes before LF.

## Read-only observation

Each kind needs a separate `observe` grant. A failure cannot authorize
dropping a frame. The attached peer receives `portable.observe` with JSON
`stream` and `media`. Look up a named view through `streaming_view_v1` during
the callback. Finish all reads and synchronization before returning on the
same thread. Never mutate, close, rebind, transfer or retain a borrowed view.

For `observe`, send a JSON line with `stream` and `media`, LF and the original
packet or concatenated planes. Supply unsigned `sequence` and `timestamp_ns`
in every media descriptor. Codes use the portable header.

| Media kind | Additional fields | Peer views |
| --- | --- | --- |
| `opus` | None | `view` is `plane0`, kind `bytes` |
| `video` | Numeric `codec`, boolean `keyframe` and `after_invalidation` | `view` is `plane0`, kind `bytes` |
| `raw` | `width`, `height`, numeric `format` and ordered `planes` with `stride` and byte `size` | `storage` is `cpu`. Each plane has a `view` named `plane0` through `plane3`, kind `bytes` |

For `observe_native`, use the `raw` grant and JSON only. Send `stream` and
a `media` object shaped like the example below. Each resource has length zero.
Register a ready, immutable surface whose actual layout matches the supplied
description. Importers must verify device compatibility and layout.

```json
{"sequence":1,"timestamp_ns":8000,"width":640,"height":480,
 "surface":{"storage":"dmabuf","fourcc":875713112,"modifier":0,
 "planes":[{"resource":"surface","offset":0,"stride":2560,"acquire_fence":"ready"}]}}
```

| Surface storage | Surface fields | Resource and view kinds |
| --- | --- | --- |
| `dmabuf` on Unix | DRM `fourcc`, `modifier`, one to four planes each with `resource`, byte `offset`, `stride`, optional `acquire_fence` | `dmabuf.fd`, `sync.fd`. Use descriptor + 1 as the address for both. The SDK duplicates them for dispatch. Wait for each acquire fence before reading. |
| `d3d11` | `resource`, `format`, `subresource` | `d3d11.texture`, a borrowed shared NT handle |
| `cv_pixel_buffer` | `resource`, `format` | `cv.pixel_buffer`, a retained CVPixelBufferRef |
| `hardware_buffer` | `resource`, `format` | `android.hardware_buffer`, a retained AHardwareBuffer pointer |

Native peers see `kind` set to `raw`, with `storage`, `format` (DRM fourcc for
DMA-BUF), `modifier`, dimensions and ordered `planes`. Each plane reports its
`view`, byte `size`, `offset` (subresource for D3D11), `stride`, and any
`acquire_fence` view named `fence0` through `fence3`. Native addresses and file
descriptors stay out of the serialized metadata.
