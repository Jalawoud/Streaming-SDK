# Session hooks for a custom viewer

Open the [native endpoint](native.md) and call `media.open` with
`{"contract":"session-hooks/1"}` plus the negotiated video parameters.
Open, dispatch and close on the same private worker. Use `media.active` to get
the enabled provider indices. `media.hook.capabilities` takes one index and
returns a boolean for every callback and for `extended`. A missing callback
returns `STREAMING_UNSUPPORTED`. Disabling an index preserves the other indices.

Only a trusted host should use this interface. The host owns negotiated
permissions, scheduling, routing and release decisions. Deliver only events
and fields authorized for this provider. No method sends a packet, makes an
HTTP request or launches a session. The standard viewer handles these tasks
when you use the [client endpoint](client.md).

The following methods have the `media.hook.` prefix. Records use the field
names and unsigned widths in [session_hooks.h](../client/include/session_hooks.h).
An LF is one byte with value 10. Send the header on a single line. The
remaining bytes may contain any number of line breaks and zero bytes.
Unless indicated, a successful call returns JSON `null`.

| Method | Input and behavior |
| --- | --- |
| `prepare` | Provider index, LF, the operation reply as a JSON object. Call before launch when a review is requested. Returns the signed provider status. One accepts, zero refuses without release, any other value aborts with release. |
| `connected` | Provider index, LF, a JSON object with this provider's admitted messages and selected connection fields. The object reaches the provider byte for byte. |
| `block` | `[index,[frame,block_index,blocks,data,parity,received_data,received_parity,outcome]]` with zero-based block index. Outcomes are abandoned, complete, recovered and partial, numbered 0 through 3. |
| `arrival` | `[index,arrival]`, LF, optional coded picture. All StreamingArrivalV1 fields are required. Omit the picture to pass a null data pointer while preserving the original byte count. The SDK checks a supplied picture against `bytes` and asks the host's `native.observe_units` peer with only the header. Return JSON `true` only when unit observation is explicitly enabled for this provider. |
| `decoded` | `[index,decoded]` with all StreamingDecodedV1 fields. |
| `presentation` | `[index,presentation]`. Supply `kind` and the fields relevant to that kind. Other fields default to zero. Only submission (0) carries frame and RTP. Present call (3) and disjoint (4) require extended facts. |
| `clock` | `[index,clock]` with all StreamingAudioClockV1 fields. The discontinuity counter is a full 32-bit value. |
| `message` | `[index,message]`, LF and up to 65,500 bytes. Check the negotiated type and allowed length before delivery. |
| `gap` | `[index,dropped]`. Zero skips delivery. |
| `counters` | `[index,counters]` before a scheduled sample poll. Omitted totals default to zero. Supply `outcomes` as four arrays in block outcome order, each containing blocks, data, parity, received data and received parity. |
| `poll` | `[index,now_us,capacity]`. A positive capacity up to 2,200,000 covers the player's connected call envelope. Use 65,536 for message-only polling. |
| `result` | `[index,tag,accepted]`, LF and optional HTTP reply JSON. Use a boolean for acceptance. An empty body conveys local delivery status. |

A poll returns JSON `null` for idle. Otherwise it returns one JSON header
with `kind`, `tag`, `message` and `length`, an LF, then exactly `length` bytes.
For kind 1 check message ownership, variant, size and all negotiated conditions
before attempting delivery. For kind 2 verify the requested operation through
the active connected route grants. The adapter checks request syntax only.
Return each receipt to the originating index using the supplied tag. Invalid
kinds, sizes and malformed route proposals receive a negative receipt
automatically and the poll returns `STREAMING_FAILED`. Do not send a second
receipt in that case. Connection, preparation and result documents share the
2,200,000-byte envelope limit.

For example, `[0,{"kind":0,"id":77,"frame":42,"rtp":90,"accepted":1}]`
submits a presentation observation. A measured display can later be reported
as `[0,{"kind":1,"id":77,"time_us":8800,"observed_us":9200}]`.
