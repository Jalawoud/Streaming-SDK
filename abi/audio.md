# Host audio

Open domain `audio` with a peer that implements an encoded audio source. One
endpoint owns one provider and at most one live stream. The adapter implements
the host SDK's `AudioProvider` and `AudioStream` traits and runs the configured
hooks through `AudioHooks`. The embedding host selects the source, authorizes
hooks and drives packet acquisition. Opening this endpoint alone does not
install a provider in a running application.

Use `{}` for a provider alone or `{"hooks":["meter","filter"]}` to register
outermost first. Supply up to 32 unique names of 1 to 64 lowercase ASCII
letters, digits or underscores. Use a separate peer context for each source.
The peer and all hooks run synchronously, so bound their execution time.

| Host method | Input | Peer method | Output |
| --- | --- | --- | --- |
| `open` | Empty | `audio.open` | Status frame without a packet |
| `next_packet` | Unsigned little-endian 64-bit timeout in nanoseconds | `audio.next_packet` | Status frame with a packet, idle or failure |
| `set_enabled` | `{"name":"meter","enabled":false}` | None | Empty |
| `cleanup` | Empty | `audio.cleanup` | Empty or cleanup report |

The provider receives the same input as the host method, subject to timeout
reductions by hooks. All hooks start enabled. Gate changes take effect on the
next call and persist across cleanup and reopen. Cleanup retires the stream
even if the callback supplies a JSON warning such as
`{"reason":"device busy","audit_id":17}`. Use a log-safe reason of up to
200 bytes. The unsigned 64-bit audit ID is optional. Close attempts cleanup
once for any remaining live stream. Call `cleanup` explicitly to receive its
report.

## Status frame

The low seven bits of the first byte specify the result.

| Value | Remaining bytes following any decision |
| --- | --- |
| 0 | None. Open succeeded or no packet arrived before the deadline |
| 1 | Unsigned little-endian 64-bit sequence followed by one nonempty Opus packet |
| 2 | None. The operation failed and requires an explicit decision |

For ordinary fulfillment the high bit is zero. For example, returning
`01 61 00 00 00 00 00 00 00 00 ff 01` supplies sequence 97 and three
payload bytes. Sequence advances over dropped packets.

Set the high bit for an explicit SDK `Decision`. Immediately after the tag,
write an unsigned little-endian 32-bit JSON byte count followed by that many
UTF-8 bytes, then any packet bytes. For example, a failed acquisition uses
tag `0x82` and the following decision.

```json
{
  "disposition": {"Changed":"FailOperation"},
  "explanation": {
    "warning":"Capture interrupted",
    "reason":"The device disconnected",
    "outcome":"The requested packet is unavailable",
    "operation":"audio.next_packet",
    "action":"FailOperation",
    "audit_id":17
  }
}
```

Use `UseFallback` or `Degrade` in both action fields for an explained
alternative or degraded success. Preserve existing audit receipts. The host
checks the decision against the result. A valid explained operation failure
travels as a status frame with C return code `STREAMING_OK`. This allows the
caller to receive the explanation and decide how to proceed. Invalid frames,
callback transport errors and contradictory decisions fail the ABI call.
An unsuccessful open leaves the endpoint closed. The peer owns its partial
resources until it returns a valid successful open and must release them on
failure. The peer context owns the device for the entire open stream. Device
handles never travel in packet bytes.

## Hooks

For each enabled hook the peer receives `audio.<name>.before` with the
timeout bytes. Return empty bytes to forward unchanged, byte 3 followed by a
new timeout to shorten the wait, or a complete status frame to replace the
operation. A replacement skips all inner hooks, the provider and that hook's
own after callback.

After forwarding, `audio.<name>.after` receives the observed result tag and
packet bytes without the decision. The SDK keeps the inner decision and
forwards it automatically for an unchanged result. Return empty bytes to
preserve the result or a complete status frame to replace it. A transformation
must preserve sequence, payload size, codec and duration. The bridge checks
sequence and size. A packet edit without an explicit decision inherits the
inner outcome, including any original fallback explanation and audit ID.
The provider is responsible for valid encoded media.
Recovery from an error or a change between idle and delivery requires an
explained decision. A bare successful replacement cannot discard a failed
decision.

## C conformance test

From the ABI directory on Linux, set `LIBDIR` to the directory containing
`libstreaming_abi.so` and run the callback fixture with assertions enabled.

```sh
cc -std=c11 -Wall -Werror -Iinclude src/audio/conformance.c \
    -L"$LIBDIR" -lstreaming_abi -o "$LIBDIR/audio-test"
LD_LIBRARY_PATH="$LIBDIR" "$LIBDIR/audio-test"
```

The fixture compares returned bytes after a hook edits a packet and checks
that closing the endpoint releases the provider and calls cleanup once.
