# Streaming protocols

A selected package can replace the network protocol. The host provider finds and authenticates peers and decides who can start a session. The session provider owns negotiation, transport, recovery and shutdown. The viewer lends it a stream I/O table for playback and input. Nothing on the wire has to be GameStream. The trusted application controls access to connections in [isolated mode](sandbox-providers.md).

[GameStream](src/session/gamestream.rs) is the linked reference implementation of the [viewer roles](src/session/provider.rs). It retains common-c, the paired host profile, codec negotiation, launch and resume rules, Opus worker and optional [paired extensions](../plugins/src/plugins/client_protocol.rs). Stock builds still link common-c. An external implementation uses only [stream_provider.h](../client/include/stream_provider.h) and its public includes. The [C example](native/tests/stream_provider.c) demonstrates a separate TCP protocol.

## Choosing a GameStream transport

The linked client shares pairing, app selection, launch, resume and playback. [ConnectRequest](src/session/gamestream.rs) selects one transport before OPTIONS. The session owner closes its workers and clears timing and controller state before another connection starts.

* GameStream and ordinary Sunshine use the unmodified common-c source at `94c65fd364d17b223f00a8763c9a5d94a66cb8dd`. The SDK includes [pinned copies of common-c, ENet and nanors](vendor/README.md). To build from a local checkout instead, set `MOONLIGHT_COMMON_CHECKOUT` to a repository containing those revisions and initialized dependencies. The [SDK build script](build.rs) exports the pinned revisions.
* The [extended provider](src/session/extended.rs) handles Sunshine peers with a requested PyroWave profile, paired Vibeshine session control, session hooks, custom transport attributes, forced controller support or an explicit timing request. It owns RTSP, ENet, video and audio. Control encryption v2 is required. Native feature bits 0–5 are reserved. The client leaves microphone capture disabled.
* Set `STREAMING_EXTENDED_GAMESTREAM=1` for an older Sunshine host that needs these extensions. `MOONLIGHT_CAPTURE_TIMING=1` requests the extended route and `0` disables the timing answer. Older hosts with a PyroWave probe or wire budget and no SDP marker use the length-prefixed receiver automatically. `STREAMING_PYROWAVE_LEGACY=1` remains a manual override for older hosts without that evidence. `STREAMING_LINK_MBPS` supplies the route capacity. An explicit incompatible codec request fails before ANNOUNCE. A consumed launch ticket is never retried through another transport.

Selecting PyroWave enables [automatic host negotiation](streaming/README.md). The client selects its receiver from the paired server information and current offer. Compatible peers use their existing protocol without installing an the client component.

## Package the two providers

Put both bindings and their native libraries in `core-plugins/` beside the backend. Each file contains one JSON object. Isolated workers have no direct socket or durable storage access. The older direct TCP example requires explicitly trusted native mode and has full client privileges.

| Binding | Example |
| --- | --- |
| `host-provider.json` | `{"contract":"host-provider/1","id":"core.host-provider.test","name":"Room directory"}` |
| `session-provider.json` | `{"contract":"session-provider/1","id":"core.session-provider.test","name":"Room stream"}` |

Export `streaming_get_media_v1` from each single-role library, for example `core.host-provider.test.so` and `core.session-provider.test.so` on Linux. A [multi-role package](native/tests/isolated_stream.c) exports `streaming_get_provider_v1` and names the owning library in each extra binding. Isolated host and session instances have separate processes even when they select the same image. Use the private handoff to transfer authorization.

Set the base size to the size of the complete role table. Supply every required callback and advertise only implemented extensions. Use `standalone-client plugins check-media` to validate the selection. Removing both bindings restores GameStream. A partial or broken selection fails before host commands or streaming.

## One approved connection

For an isolated protocol, follow [the connected example](native/tests/connected_provider.c). Set `STREAMING_CONNECTED_PEER` and the full size of `StreamingConnectedHostV1` or `StreamingConnectedSessionV1` in [stream_provider.h](../client/include/stream_provider.h). Keep the ordinary callbacks. They run without a peer when approval is absent and should return failure if the protocol requires a connection.

The trusted Rust application may install [`install_protocol_peer_resolver`](src/plugins/native/protocol/peer.rs) once before dispatch. Review the selected provider ID, release, image digest, command, activation and paired target. The address in a request is an untrusted hint. Ask the user before introducing an eligible peer. Call `request.approve(endpoint, stream)` with a newly connected TCP stream matching that exact approved socket address. Keep the returned revocation handle and return the single-use approval. Backend defaults grant no connection. An embedding resolver and the operator command below cannot be combined.

### Operator review in the Tsuki backend

For macOS, use a [sealed media package](sandbox-providers.md#sealed-media-libraries-on-macos) for each role and review the SHA-256 of the entire .media file. Host and session providers use distinct bundle identities, even with the same source library. The Apple broker validates an exact TCP endpoint and checks the connected peer address. The Linux and Windows PeerGrant crate is platform-specific. All three use the same role, image, invocation, operation and lifetime checks in the application.

Linux, Windows and macOS operators can authorize connected callbacks for one invocation. This command follows the existing explicit review and receipt pattern. It is available only with isolated providers. No launcher, provider message, settings file or advertised capability automatically activates it. The reviewer must independently verify the exact endpoint with the owner of the paired service. An ordinary GameStream pairing does not authorize a third-party protocol.

Create a local JSON file containing the exact command and independently approved provider metadata. Replace this illustrative hash and loopback endpoint with verified values.

```json
{"command":["probe","reviewed-room"],"host":{"id":"core.host-provider.connected","release":"1.2.0","sha256":"0000000000000000000000000000000000000000000000000000000000000000","endpoint":"127.0.0.1:9000"}}
```

Run `tsuki plugins connected-v1 inspect FILE`, check the returned application, command, image, release and numeric TCP destination, then explicitly supply the approved receipt to `tsuki plugins connected-v1 run FILE RECEIPT probe reviewed-room`. Inspection checks the selected package IDs, releases and bounded executable digests without loading provider code or making a connection. Execution checks both selected roles before any connection and checks the live worker image again per request. Never automatically forward an inspection result. The receipt binds the file bytes and application to an operator invocation. It is a reproducible confirmation of selected inputs, not a secret, signature or remote identity proof.

Supported commands are probe, list-apps, resume-status and stream with an exact address and app argument. Stream requires an additional session object naming its independent session-provider image, release and destination for negotiate. Each role receives at most one connected stream for the current activation. No raw socket, DNS, discovery approval or automatic reconnect is granted. Edit or remove the review file to withdraw all its connections. The application checks before and after connection and polls the local file every 100 ms while the command is active. An observed change permanently retires that invocation. A new invocation requires explicit approval. Changes between polls may go unseen. Use a local regular file in a trusted directory. The broker cannot recall bytes already sent.


The host callback can borrow that one connection only during `call_connected`. The session has a separate approval for `negotiate_connected`. The same session peer remains available through the size-checked `StreamingConnectedIoV1` tail on start, pump, event and stop. Never retain the table after a callback. No plugin chooses an endpoint or receives a socket. Each positive result can be short. A zero result signals end of stream. Return code −2 means retry later and −1 means stop. Use at most 65,535 bytes per read or write, 10,000 operations and 128 MiB per second, subject to the smaller per-turn budgets in the [media guide](sandbox-providers.md).

This grant permits arbitrary payloads on that connection. Only grant it to a provider authorized to send the data it receives to that peer. It provides no trusted framing, encryption, identity verification or content filtering of its own. Revocation closes the stream for subsequent work and cannot retract bytes already sent.

## Host provider

`call` receives a NUL-terminated operation name, length-delimited UTF-8 JSON and a synchronous reply writer. Return zero on success. Check every write. For commands, the JSON is an array of trailing command-line strings. The CLI streams output to stdout. The [embedded client](../abi/client.md#browsing-and-pairing) collects bounded replies separately. Each backend command can run in a fresh process. The provider owns durable state.

| Operation | Arguments and response |
| --- | --- |
| `discover` | `[]` → `{"hosts":[{"address":"example:room","name":"Studio"}]}` or `{"service":"_example._tcp.local."}` to use the SDK or launcher mDNS browser. Candidates confer no trust. |
| `probe`, `pair`, `list-apps`, `quit`, `resume-status` | `["example:room"]` → human-readable CLI response. Windows GUI pairing uses the next operation. |
| `ui-pair-v1` | Establish trust for the supplied address. Return success only after completing the provider's authentication flow. |
| `ui-status-v1` | Address → `candidate -` or `paired HEX` where HEX is the lowercase hex of the verified UTF-8 identity. |
| `ui-library-v3` | Address → one authenticated JSON snapshot as below. |
| `ui-cover-v2`, `ui-quit-session-v1` | Address, app ID and hex identity → image bytes or quit result. Check identity and current selection before acting. |
| `authorize` | A stream request object → up to 1 MiB of private opaque bytes for `negotiate`. This reply stays inside the backend. |

```json
{"identity":"room-server","name":"Studio","idle":true,"apps":[{"id":"painting/demo","name":"Paint","running":false}]}
```

For Qt launchers use short address tokens that can be stored as settings keys. Discovery accepts up to 64 hosts in 64 KiB. Use distinct nonempty string app IDs other than `"0"`, at most one running app and none when idle. Identity, name, app IDs and titles must fit 512 UTF-8 bytes each. Keep protocol-specific workflows in the provider or a [custom launcher](../client/README.md). Return an error for unsupported operations.

A stream request includes `address`, `app`, `host` (the selected library identity, if any), `resume`, `mode` (width, height and fps), `profile`, `bitrate_kbps`, `audio`, `channels`, `channel_mask`, `host_speakers`, `invocation` and `viewer` (max_video_bytes and max_pixels). Optional values can be null. Treat media preferences as hints. The host provider must verify the peer, requested app, identity and any invocation. Keep credentials out of arguments, replies to commands and logs. Only the two providers interpret the private handoff.

## Session provider

1. `negotiate` receives the same request and the borrowed handoff. Exchange capabilities with the peer and keep connection state in the instance. Write up to 64 KiB of JSON describing local playback. For example, `{"video":{"width":1280,"height":720,"fps":60,"profile":"h264"},"contacts":true}` enables video and contact input. Use `{"video":null}` for audio or data without a window. Return zero on success.
2. Once the viewer is ready, the session instance moves exclusively to its worker. Return zero from `start` when connected. Check the I/O table version and size. Borrow it only during callbacks on this thread.
3. `pump` processes bounded work. Honor `wait_us` and poll `stopped` during waits. Return 0 for idle, 2 to run again immediately, 1 for a clean remote end, or a negative value for failure. The viewer services `event` between pumps.
4. Each successful start receives one `stop`, including after cancellation or pump failure. Release any remote held inputs there. Each successful open receives one `close`. Undo partial startup in `close`, which can run on the original thread if viewer setup fails. Never retain a borrowed pointer or throw across the ABI.

## Stream I/O

* The optional `video_frame` tail accepts [VsFrameV1](../client/include/stream_compat.h). Check `io->size` through the end of this member and check the function pointer before using it. Set version 1, the full byte size, original RTP timestamp, and receive and assembly times from `now_us`. Only independent PyroWave frames may supply a packet map. Packet sizes must sum to the payload length. The viewer copies the data before returning. Older providers keep the original `video` callback and table prefix.
* `video` submits one complete coded picture with sequence, source microseconds (zero if unknown) and an independent-picture flag. Return 1 requires a fresh independent picture. Call `discontinuity` on loss. The viewer can also issue `refresh`. The stock viewer needs a supported decoder profile, 256–8192 pixels per dimension, at most 3840 × 2160 total pixels, integer 10–9999 FPS and up to 1 MiB per ordinary coded picture.
* `submit` routes a borrowed [StreamingDataViewV1](../client/include/provider_extensions.h) to `audio-output` or `data-output`. Describe encoding, framing, layout and rate as applicable. An opaque data stream may leave channels, rate and stride zero. A data-aware sink can accept custom encodings and fragmented records. The session provider controls record boundaries and ordering. Return 0 means accepted, 1 means dropped or busy, and −1 means failed or unsupported.
* A general data stream requires a package sink. Audio without a data-aware sink accepts complete interleaved `pcm_s16le` blocks up to 1 MiB, subject to device support. The SDL fallback queues up to eight blocks. The public interface prescribes no wire bitrate, sample cadence or speaker preset.
* `now_us` supplies a local monotonic clock. `audio_clock` returns 1 with a clocked package output's playback position in that domain, or 0 when unavailable. `feedback` requests a local controller pulse lasting 1–250 ms, subject to focus and device availability.

`event` gets one JSON object with a `kind`. Return zero to accept or ignore it. The viewer handles focus, local shortcuts and mapped input releases. If the bounded queue fills, the session fails to avoid silently losing releases.

| Kind | Fields |
| --- | --- |
| `refresh`, `presented` | Refresh has no fields. Presented carries the cumulative submission `count`, which does not measure physical display time. |
| `key`, `button`, `text` | `code, down, modifiers` or `button, down` or `text` |
| `move`, `scroll`, `position` | `x, y` with `width, height` on absolute position |
| `contact` | `pen, phase, id, x, y, pressure, major, minor, rotation, tool, buttons, tilt` using [desktop report conventions](../client/include/desktop_provider.h) |
| `controller`, `pad` | `family, touchpad, capabilities` or `active, state`. State has `buttons, lt, rt, lx, ly, rx, ry`. |
| `additional` | `pads` array with null for absent devices, otherwise `family, battery_supported, state, battery`. Forwarded snapshot devices can include `telemetry` with `capabilities, motion, sensor, fingers, contact` in the units and array order of `StreamingPadSnapshotV1`. Omitted telemetry releases all contacts. |
| `motion`, `battery` | `sensor, value` (three axes) or `state, percent` |
| `pad_mouse`, `pad_touch` | `x, y, left, right` or `surface, finger, phase, x, y, pressure` |

## Verify a replacement

Build the [standalone client](README.md#run-without-an-application-checkout) first to cache its Cargo dependencies. From the SDK root on Linux, run the [loopback test](tests/test-stream-providers.py) with Xvfb or a focused X11 desktop.

```sh
xvfb-run -a python3 -B runtime/tests/test-stream-providers.py --external
```

On a Wayland desktop with presentation feedback, omit `xvfb-run -a` and append `--wayland`. The test compiles providers against the public C headers. With `--external` it also builds an [independent Rust viewer](tests/fixtures/consumer.rs) offline. That viewer uses the [Rust binding](../abi/bindings/rust/README.md) and links the C runtime into its own executable.

The viewer pairs, selects an opaque app ID, loads artwork, plays and resumes in one process. The peer checks the selected identity on every request. Refreshing the catalog invalidates the previous generation locally. If the host changes at the same address, the peer rejects artwork, quit and resume requests for the old identity. The test checks both sessions' audio and data byte for byte, along with local input, refresh and cancellation. The simulated protocol's ticket is a correlation marker for the test peer.
