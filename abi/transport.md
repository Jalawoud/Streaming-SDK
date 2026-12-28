# GameStream transport

The `transport` domain wraps [streaming-compat](../runtime/streaming/README.md)
(GPL-3.0-or-later). It processes authenticated, decrypted datagrams supplied
by the application. It never opens a socket or supplies access to another
session. Open one endpoint per stream. The endpoint owns its receiver and
does not require a peer. All binary integers are little-endian unless the
packet protocol itself specifies otherwise. Methods return INVALID for
bad request shapes, FAILED for unrecoverable FEC, and UNSUPPORTED for
unavailable operations. The receiver follows SDK behavior for malformed
network packets, including discarded packets with no emitted frame.

## Choose a profile

Open with `{}`. The following operations take JSON and return JSON.

- `constants` takes no input and returns the protocol revision, codec masks,
  packet map limits and flags, and PCM properties.
- `offer.attribute` accepts `[sdp,key]` and returns the trimmed value or
  null. Duplicate matches are invalid.
- `offer.select`, `offer.announce` and `offer.scm` accept an object with
  unsigned 32-bit `codecs`, `link`, `pace`, boolean `ten`, `full`, `hdr`,
  `legacy`, `compression`, and string `sdp`. Omitted fields default to
  zero, false or empty. Only set compression when both ends are compatible.
  The SCM query returns the profile bit. The other two methods return
  `format`, `framing`, `compression`, `full_range` and `body`. Only announce
  populates the SDP body. Use the current authenticated launch's offer.

For example, passing
`{"codecs":8388608,"sdp":"a=rtpmap:99 PYROWAVE/90000\r\n"}` to
`offer.select` selects format 3 and framing 1.

## Receive video

Open a new endpoint with the selected profile, for example
`{"framing":1,"packet_size":1024,"timing":true}`. Framing codes are
1 records, 2 length-prefixed, 3 complete, 4 Foundation, 5 ordinary NV
(default) and 6 Helios. Packet size is 256–1392, default 1392, excluding
the 16-byte RTP header. Timing defaults to false. The NV family
(1, 2, 3, 5) also accepts `"repair":false` to disable built-in repair.

- `video.push` accepts a binary 64-bit timestamp in microseconds, a
  64-bit deadline (all bits set means no deadline), then the datagram.
  When migrating from `vs_receiver_push`, translate its unknown deadline
  of zero to `UINT64_MAX`. Here zero is an explicit deadline.
  `video.expire` accepts just the timestamp to flush expired NV frames.
- Both return a 32-bit byte count, exactly that many bytes of UTF-8 JSON
  event array, and the concatenated binary frame payloads. Start events
  contain `start` (sequence number) and `rtp`. Frame events contain
  `sequence`, `rtp`, `source_us`, `receive_us`, `reassembled_us`, `capture_host_us`,
  `processing`, `independent`, `critical`, `packets`, `offset` and `length`.
  Offsets are relative to the end of the JSON metadata. Every packet is
  a pair `[size,flags]`. An empty array means no new events.
- `source_us` starts at zero for the first emitted frame. Each subsequent
  frame advances the receiver clock by the wrapping 32-bit RTP difference.
  Accumulated 90 kHz ticks are converted to microseconds with integer
  truncation. Copied and borrowed delivery share this timeline, including
  frames emitted on expiry. Start events and discarded packets do not advance it.
- `video.first`, `video.stats` and `video.reports` take no input and return
  JSON for NV receivers. They respectively return the pending
  `[sequence,rtp]` or null, cumulative counters, and the drained per-block
  reception reports. Drain regularly as the SDK retains up to 16 reports.
- `video.valid_map` accepts JSON `[length,critical,packets]` and returns
  a boolean. The map check needs the payload length only.

### Copy or borrow a frame

`video.copy` accepts a little-endian u32 JSON byte count, that many bytes
of a UTF-8 descriptor object, and the frame data. Fields are `sequence`,
`rtp`, `flags`, `critical`, `source_us`, `receive_us`, `reassembled_us`,
`capture_host_us` and `packets`. Omitted fields default to zero or an empty
map. The SDK builds a version 1 frame view from the supplied bytes and
returns one event in the `video.push` format. Bit 0 of flags marks an
independent frame. The native copy drops source timing and sets processing
to zero. An invalid packet map, unsupported flags or empty frame is rejected.
No descriptor accepts memory addresses.

To avoid copying frame data into the result, open with a peer and use
`video.push_borrowed` or `video.expire_borrowed` with the same inputs as
their copying equivalents. They return empty bytes and deliver individual
JSON events in receiver order through `transport.start` and
`transport.frame`. The frame event has offset zero. During that callback
only, request `streaming_view_v1` with name `frame` and kind `bytes` on the
calling thread. The view is read-only and expires on return. Finish all
reads before returning an empty success acknowledgement. The first peer
failure or invalid acknowledgement fails the call and suppresses remaining
deliveries for this input. Receiver state has already advanced. Continue
with the next packet rather than retrying consumed data.

## Recover individual blocks

`fec.repair` and `fec.recover` take a one-byte data shard count,
one-byte total count, one mark byte per shard (nonzero means missing),
then equal-width binary shards including placeholders for missing data.
For `fec.recover`, insert the coefficient matrix between marks and
shards, one byte per coefficient in parity-row then data-column order.
The output is all concatenated shards, including repaired data and
unchanged parity. The request after the two count bytes is limited to
4 MiB. `fec.repair` uses the built-in video coefficients.

## Controller and haptics

- `controller.slot` accepts a JSON controller ID and returns the JSON slot
  or null. `controller.status` and `controller.binding` accept JSON
  `[id,flags]` and `[id,owner]` respectively and return wire packets.
- `controller.input` accepts a u32 kind followed by the body.
  `controller.attributes` accepts an i32 ID and 76 descriptor bytes.
  `controller.microphone` accepts an i32 ID, u32 sequence, u16 sample
  count and Opus bytes. These methods return wire packets.
- `controller.feedback` takes a u16 message kind and payload, returning
  the JSON controller ID or null.
- `controller.haptics` validates a PCM payload without the message kind
  and returns u16 controller ID, u32 sequence, and signed stereo i16 PCM.

For a custom NV receiver repair callback, open with `"peer_repair":true`
and supply a peer. The synchronous `transport.repair` callback takes the
same input and output as `fec.repair`. Only missing data shards may change.
A callback error, incorrect length or changed received/parity shard
indicates failed repair to the receiver. The normal SDK loss policy and
per-block reports still apply. This option conflicts with `"repair":false`.
