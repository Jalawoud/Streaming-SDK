# Native stream providers

The `native` domain adapts both roles in [stream_provider.h](../client/include/stream_provider.h) to the common C API. Enable `client-managers` and select a trusted [host and session package](../runtime/stream-providers.md). As with [other native providers](native.md), supplied code runs with the application's privileges. Use a trusted application peer. Keep requests, grants and native configuration inside the application.

## Connect

1. Open `native` with the application's manager configuration and peer. Pass `{"contract":"host-provider/1"}` to `media.open`. Check for one enabled host. The peer must approve `native.authorize` before the SDK loads each role.
2. Use `media.host.call` for public commands such as `["discover",[]]` or `["ui-status-v1",["example:room"]]`. The second array contains strings. Read the raw response using the [command's expected format](../runtime/stream-providers.md#host-provider). The SDK accepts the runtime's public host operation names. Requests fit 1 MiB. Replies fit 2 KiB for status, 64 KiB for discovery, UI pairing and conditional quit, or 8 MiB for other commands. For streaming command output, pass the same input to `media.host.write`. The peer receives each nonempty output span synchronously as raw bytes in `native.host.write`, with a matching borrowed `payload` view. Return JSON true to accept or false to abort. The method returns empty bytes on success. Like the command-line client, this mode accepts up to a 64-bit byte count across writes. Discard incomplete output if the command fails. Neither command method accepts authorization.
3. Send the [stream request object](../runtime/stream-providers.md#host-provider) to `media.host.authorize`. The host provider verifies trust, application, identity and invocation. The SDK selects and checks the paired session provider from the same manager before asking the host for authorization. It passes the same request and the private host reply directly to session negotiation. The authorization reply stays inside this call. Limits are 1 MiB each for the request and handoff and 64 KiB for negotiation. The public result contains `video` and `contacts`. Video is null for headless playback or has `width`, `height`, `fps` and `profile` using the standard viewer limits. Reopen the host for a new attempt.
4. Prepare playback, then drive the session on the original endpoint or transfer it once as described below. Application code owns its decoders, outputs, input devices, timing and cancellation.

## Transfer to a worker

After negotiation and before start, export the `stream` service. Transfer the opaque grant to the worker. Open a new `native` endpoint there using exactly `{"stream":true}`, the grant and a new peer. Release the grant after open. The grant accepts one successful open and carries the negotiated instance and its loaded module. The original host can close immediately after export. The worker cannot load providers, borrow native tables or export the stream again. A discarded unconsumed grant closes the instance without starting it.

## Drive the session

All calls run on the endpoint's opening thread. Empty inputs use zero bytes. Successful start, event and stop calls return JSON null.

| Method | Input | Behavior |
|---|---|---|
| `media.stream.now_us` | Empty | Returns local monotonic microseconds. Builds with `client` use the viewer frame clock. Other builds use a process-relative origin. |
| `media.stream.start` | Empty | Check cancellation and start the provider once. A failed start closes the instance. |
| `media.stream.pump` | Unsigned wait budget in microseconds | Returns 0 for idle, 1 on clean remote end or 2 for an immediate repoll. After 1, send any remaining release events and stop. |
| `media.stream.event` | [Viewer event](../runtime/stream-providers.md#stream-io) with a string `kind`, up to 1 MiB | Deliver one event synchronously. |
| `media.stream.stop` | Empty | Stop and close the instance. |

Each successful start gets exactly one stop before close. A failed provider pump or event retires the session immediately. Closing the media or endpoint also retires an active session. Finish any use of borrowed data during each callback. Keep the peer and playback resources available through stop.

## Peer calls

The session receives the full `StreamingStreamIoV1` table. Its callbacks invoke the peer synchronously on this same thread. Return JSON unless the table specifies an empty response.

| Event | Input | Response |
|---|---|---|
| `native.stream.stopped` | Empty | Boolean cancellation status. Checked before start and while dispatching media. |
| `native.stream.video` | Header with `sequence`, `source_us`, boolean `independent`, then coded bytes | 0 accepted, 1 discontinuity or −1 rejected |
| `native.stream.frame` | Header with `sequence`, `rtp`, `flags`, `critical_packets`, `source_us`, `receive_us`, `reassembled_us`, `capture_host_us`, `packets`, then coded bytes | Same as video |
| `native.stream.audio`, `native.stream.data` | [Output submit](native-outputs.md) header and record bytes | 0 accepted, 1 dropped or −1 failed |
| `native.stream.feedback` | `[low,high,duration_ms]` for 1–250 ms | Boolean acceptance, subject to device availability and focus |
| `native.stream.discontinuity` | Empty | Discard the prediction chain and return empty bytes |
| `native.stream.audio_clock` | Current stream clock in microseconds | Null or `{"position":45,"time_us":1000,"rate":48000,"discontinuity":0}` in this same domain. Convert device timestamps by age if their origin differs. |

For video, frame, audio and data the input is a UTF-8 JSON header, one LF byte and the unmodified binary payload. A temporary `payload` view of kind `bytes` also exposes the payload alone. Forward audio and data to separate `native` output endpoints using `media.audio.submit` or `media.data.submit` and translate their booleans to acknowledgment codes. Each callback accepts up to 16 MiB of sample or data bytes and 1 MiB of descriptor JSON. A descriptor is preserved as the original JSON text in a string.

Ordinary pictures fit 1 MiB. The optional frame callback preserves [VsFrameV1](../client/include/stream_compat.h) timing and flags. The `packets` array contains `{"size":2,"flags":0}` records. Only independent PyroWave pictures accept a packet map, up to 4 MiB and 4096 checked packets. Supply bit 0 of `flags` as the decoder's `idr` boolean when forwarding a packet map.
