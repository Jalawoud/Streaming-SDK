# USB/IP over application streams

Open `usbip` with `{}` and a trusted peer. Enable `viewer-modules` or
`host-modules`. Use one handle and one peer context per session on a worker thread.
The application supplies the streams, authentication, encryption, timeouts and
device grants. In this default mode the endpoint opens no sockets and attaches no OS devices.
For the optional signed receiver, see [macOS receiver](#macos-receiver).

## Import or serve a device

1. Call `list` with empty input for a descriptor array. This uses one fresh wire.
2. Call `import` with `{"bus_id":"2-7"}` on another wire. Verify the returned
   descriptor against the approved device. `device` with empty input reads it again.
3. Call `submit` with a transfer, for example
   `{"endpoint":1,"input":true,"length":4}`. The completion can be short,
   for example `{"status":0,"actual":2,"data":[11,12]}`.
4. Call `disconnect` with empty input to release the wire. Closing the handle
   also releases it. A failed SDK transaction retires the stream. Request a
   fresh import before trying again.

A transfer has an endpoint number 0–15, direction `input`, and `length` up to
65,536 bytes. Optional `interval` and eight-byte `setup` default to zero.
For OUT, supply exactly `length` bytes in `data`. IN requests and OUT replies
carry no bytes. All byte arrays inside JSON use integers 0–255. Negative Linux
USB statuses such as -32 are device completions, separate from ABI errors.

For isochronous I/O use `submit_iso` with
`{"transfer":{"endpoint":1,"input":true,"length":7},"start_frame":99,"lengths":[4,3]}`.
Use a nonzero endpoint and 1–4,096 positive packet lengths totaling the transfer
length. The completion adds `packets`, one `[actual,status]` pair per packet.
IN bytes are packed without gaps, including after short or failed packets.

On the exporting side, `serve` takes `{}` or `{"advertise":true}` and handles
one management connection. Listings are private by default. The reply is
`"list"` or, once the importer closes its wire, `"import"`. Implement these peer callbacks.

| Callback | Input | Reply |
| --- | --- | --- |
| `device.info` | empty | One authorized descriptor, as below |
| `device.transfer` | Transfer, one per isochronous packet | Completion with `status`, `actual`, `data`. On USB error use negative status, 0 and [] |
| `device.begin_detach` | empty | Boolean, true only after fully isolating session input and feedback |

On first revoked transfer, the exporter asks `device.begin_detach` once. False
or unsupported returns USB shutdown (-108) for pending transfers. True allows
only the isolated neutral device to finish outstanding work. Close the transport
to stop a blocked serve.

```json
{"path":"/usb/2-7","bus_id":"2-7","bus":2,"number":7,"speed":2,
 "vendor":4617,"product":1,"revision":3,"class":[0,0,0],
 "configuration":1,"configurations":1,"interfaces":[[3,0,0]]}
```

Only listings include interface triples. Imported descriptors have `interfaces: []`.
Use nonempty printable ASCII without spaces, up to 255 bytes for the path
and 31 bytes for the bus ID.

## Forward an existing export

Use the SDK bridge on both sides of a dedicated authenticated wire. Supply a
selection such as `{"bus_id":"2-7","vendor":4617,"product":1}` to each side.

* `forward.export` selects the operator-approved physical bus ID. It requests
  separate local streams to the same daemon for list and import, checks the IDs
  at both stages, removes the physical path and bus ID, then relays until close.
* `forward.accept` takes the approved IDs and a **fresh private bus ID chosen by
  the receiving application**. It validates the introduction and retains the wire.
  Call `forward.serve` with empty input once per local receiver connection.
  A `"list"` result keeps the wire available. Import completion or a transport
  error retires it. Use `disconnect` to abandon a pending import.

## Stream callbacks

`wire.open` receives a JSON object with `method` and the applicable
`bus_id` (import), `advertise` (serve), or `selection` (forwarding).
Only return JSON true after checking the actual session, direction, selected
device and consent, and binding a fresh authenticated stream to this peer
context. False denies the request. Never interpret a caller's bus ID as
authority. For forwarding, `local.open` takes the JSON string `"list"`,
`"import"` or `"receiver"` and similarly requires true. Supply only authorized
local connections. `local.is_loopback` takes empty input and must confirm
the actual local peer with JSON true before I/O.

| Callback | Input | Reply |
| --- | --- | --- |
| `wire.read`, `local.read` | JSON maximum byte count | Raw bytes up to that count, empty for EOF |
| `wire.write`, `local.write` | Raw bytes | JSON count consumed, short writes allowed |
| `wire.flush`, `local.flush` | empty | empty, after flushing |
| `wire.close`, `local.close` | empty | empty, release the stream exactly once |
| `local.try_read` | JSON maximum byte count | Raw tag byte 0 alone for pending, or 1 followed by up to that many bytes. Tag 1 alone means EOF |
| `wire.live` | empty | JSON boolean for current authorization before transfers and during forwarding |

Write exactly one reply even when empty. Return callback errors with a nonzero
status and a useful UTF-8 diagnostic. An explicit `disconnect` can report
cleanup errors. Closing the handle performs best-effort cleanup. Use bounded
I/O and wake blocked callbacks by cancelling the application transport from
outside the handle. Revoking a forwarding grant at an idle poll lets the SDK
send a close frame. If cancellation interrupts a write, the affected caller
receives the transport error and must discard that connection. Never re-enter
the same handle from a callback.

## macOS receiver

On macOS, open a separate `usbip` handle with `{"macos_receiver":true}` and a
trusted local peer. This mode accepts only the five methods below. It uses the
[SDK's signed MacUSBIP receiver](../modules/usbip/README.md#signed-macos-receiver)
and private loopback connection. No method accepts a bundle path or executable.

| Method | Behavior |
| --- | --- |
| `macos.available` | Empty input. Return the SDK's boolean availability and signature check. This grants no later action. |
| `macos.attach` | Empty input. Transfer ownership of a callback device with a fresh, unpredictable private bus ID to the SDK worker. An empty success reply means startup was handed off. Verify enumeration separately through device I/O. |
| `macos.finished` | Empty input. Return true if the worker exited. An observed callback failure closes the attachment and reports the error. |
| `macos.close` | Empty input. Detach and join the worker. Success is empty. The attachment is retired even on a worker or detach error. |
| `macos.forward` | Send `{"vendor":4617,"product":1}` and supply an authenticated wire. Block until the signed receiver or forwarding session ends. Success is empty. |

For each availability check, attachment or forward, `macos.bundle` receives
empty input. Return **raw UTF-8** for an absolute application-owned `.app`
bundle, or empty bytes for the SDK's bundled or installed default. Use only
local configuration. The SDK checks the signing requirement before launch.

Every explicit method requires a fresh JSON true from `macos.authorize`. The
request contains `method`, `bundle` (null for the default) and `target`.
Availability uses a null target. Forwarding uses the vendor and product IDs,
then `wire.open` with method `macos.forward` and those IDs in `selection`.
Keep checking session consent and the controller grant in `wire.live`.
Attachment uses the original `device.info` descriptor in `target.device`
and a locally generated `target.private_bus_id`. The same target and bundle
are presented for status and close. A denied explicit close preserves the
attachment. Releasing the handle always cleans up its own worker.

Keep the peer thread-safe and alive through close. For local attachments
`macos.live` takes empty input and returns the current boolean grant at startup
and before each transfer. The SDK worker invokes `device.transfer` and
`device.begin_detach` as described above. Revoke immediately, call
`macos.close` on the handle's owning thread and avoid waiting on that thread
inside callbacks. Close can block while the signed receiver detaches.
