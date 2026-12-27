# GameStream transport

The `transport` domain wraps [stream-compat](../runtime/streaming/README.md)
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
  `video.expire` accepts just the timestamp to flush expired NV frames.
- Both return a 32-bit byte count, exactly that many bytes of UTF-8 JSON
  event array, and the concatenated binary frame payloads. Start events
  contain `start` (sequence number) and `rtp`. Frame events contain
  `sequence`, `rtp`, `receive_us`, `reassembled_us`, `capture_host_us`,
  `processing`, `independent`, `critical`, `packets`, `offset` and `length`.
  Offsets are relative to the end of the JSON metadata. Every packet is
  a pair `[size,flags]`. An empty array means no new events.
- `video.first`, `video.stats` and `video.reports` take no input and return
  JSON for NV receivers. They respectively return the pending
  `[sequence,rtp]` or null, cumulative counters, and the drained per-block
  reception reports. Drain regularly as the SDK retains up to 16 reports.
- `video.valid_map` accepts JSON `[length,critical,packets]` and returns
  a boolean. The map check needs the payload length only.

Frame bytes are copied into the response. Use the existing native
[frame view interface](../client/include/stream_compat.h) for borrowed
frames. Custom native repair pointers are not accepted.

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
