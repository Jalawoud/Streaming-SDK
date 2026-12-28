# Audio and data output

Open the [native domain](native.md) with an application callback that authorizes the selected packages. Open one output with `media.open`. Use `{"contract":"audio-output/1","channels":2,"rate":48000}` for stereo at 48 kHz or `{"contract":"data-output/1"}` for opaque data. The optional data channels and rate default to zero. Calls go to the first active provider for that claim. Close the session with `media.close` on success or failure.

Call `media.audio.capabilities` or `media.data.capabilities` with no payload to inspect the selected provider index and the `legacy_audio`, `clock`, `submit` and `feedback` callback flags. Query again after disabling a provider. A data-aware audio provider can support `media.audio` through `submit` alone. As in the standalone data stream, audio channel count and rate must be positive. The selected provider determines which custom layouts it accepts.

## Audio

`media.audio` queues a complete, nonempty batch of interleaved little-endian signed 16-bit PCM, up to 16 MiB. The SDK prefers the provider's data-view callback and supplies a complete `pcm_s16le` record at the negotiated rate and channel count. For a legacy provider it converts to native signed samples and calls the original audio callback.

`media.audio.clock` accepts a JSON unsigned integer with the current system-wide monotonic time in microseconds. Use QPC on Windows or CLOCK_MONOTONIC on Linux. A sample such as `{"position":480,"time_us":10000,"rate":48000,"discontinuity":1}` preserves both 64-bit values and the provider's discontinuity counter. The result is `null` for an absent or unavailable clock, a zero rate or a sample outside the interval from 1 through the supplied time. A missing or disabled provider is an error.

## Self-described records

`media.audio.submit` and `media.data.submit` both take one UTF-8 JSON header, an LF byte and any binary payload. This follows [StreamingDataViewV1](../client/include/provider_extensions.h). For example, send the header below followed by LF and four sample bytes. The second half of this record uses `offset` 4.

```json
{"encoding":"pcm_s16le","channels":2,"rate":48000,"speaker_mask":3,"frame_bytes":4,"record_bytes":8,"offset":0}
```

| Field | Meaning |
|---|---|
| `encoding` | Required nonempty format name using printable ASCII without spaces. |
| `event` | `begin`, `chunk` or `end`. Defaults to `chunk`. Only chunks carry payloads. |
| `channels`, `rate` | Default to the open values. Audio requires a matching layout. |
| `speaker_mask` | Optional speaker bit mask. A nonzero mask needs one bit per channel. |
| `frame_bytes` | Byte stride. Audio requires a positive stride. For `pcm_s16le` or `pcm_s16be` the default and minimum are twice the channel count. Legacy PCM requires exactly that width. Unframed data defaults to zero. |
| `record_bytes`, `offset` | Unsigned 64-bit logical length and starting byte. Default to payload length and zero. The record must contain the chunk and be divisible by any positive stride. Individual fragments can split a frame. |
| `descriptor` | Optional original UTF-8 JSON as a string, preserving all bytes. A JSON object also works and is serialized by the SDK. |

For a stream, send `begin` with a descriptor and no data, then ordered chunks and an empty `end` on clean completion. A decoder can send successive complete audio chunks alone. The caller controls ordering and record boundaries. The SDK validates each call and lends its bytes only until the provider returns. A legacy audio provider accepts complete signed 16-bit PCM chunks in either byte order. It acknowledges compatible begin and end events without submitting samples.

Each call accepts up to 16 MiB of payload, a descriptor of up to 1 MiB and a complete encoded header of up to 8 MiB. The logical record may be larger. The SDK allocates no storage proportional to `record_bytes`.

All three submission methods return JSON `true` for accepted or `false` for declined or dropped. A provider failure returns an SDK error. When using the standalone pipe convention, stop sending on any decline or error.

## Forwarding stream callbacks

Open one sink endpoint per role on the thread handling the [session](native-stream.md). Forward `native.stream.audio` and `native.stream.data` payloads unchanged to `media.audio.submit` and `media.data.submit` respectively. Convert the sink result to the session provider's status, using 0 for accepted, 1 for declined and −1 for failure. A callback cannot reenter its busy session endpoint.

For `native.stream.audio_clock`, query `media.audio.clock` with the current system-wide monotonic time. Convert the sample to the session clock by subtracting its age from the timestamp supplied to the peer. Return `null` when the sample is unavailable or the converted time is nonpositive.
