# Host clipboard

Build with `host-modules`. Open `clipboard` from the trusted application with a
peer and one operator grant for the verified owner and authenticated device.

```json
{"provider":"peer","device_handle":"device-1","grant":{"owner":"example.host","operations":["read","write"]}}
```

Grant only the required operations. Use `peer` for an application-provided
clipboard or `desktop` for the SDK's [platform provider](../modules/host/README.md).
Opening the handle does not touch the clipboard. Keep the registration private
to the application. Never accept the grant, owner or device identity from a
remote request. Close on the opening thread to release the peer.

## Authorization

For every probe, read and write, the adapter first checks the operation against
the grant. It then sends `clipboard.authorize` a request like this one.

```json
{"service":"streaming.desktop-text","provider":"peer","caller":"example.host","device_handle":"device-1","operation":"write","probe":false,"bytes":5}
```

Return JSON `true` only after checking the live operator grant, pairing, route,
scope, service version and device policy for this request. The callback receives
the byte count without the text. Probes set `probe` to true and `bytes` to zero.
Missing grants return `STREAMING_INVALID`. A denial, malformed answer or
callback failure returns `STREAMING_FAILED` before provider access.

## Calls

| Method | Input | Reply |
| --- | --- | --- |
| `descriptor` | Empty | SDK service descriptor, including both supported operations regardless of grant |
| `available` | Raw `read` or `write` | JSON boolean for a provider probe. Each transfer requires fresh authorization |
| `read` | Empty | Completion containing a text string |
| `write` | Raw UTF-8 | Completion containing an empty acknowledgment string |

Use at most 1 MiB of UTF-8 without NUL bytes in either direction. Empty text
is valid. The SDK text service returns a [completion](../host/src/outcome.rs)
such as `{"result":{"Ok":"hello"},"decision":{"disposition":"Fulfilled"}}`.
Check `result.Err` for `Invalid` (bad request) or `Unavailable` (provider failure
or invalid reply). The failure decision carries its explanation even if the
`clipboard.diagnostic` callback drops the warning. Acknowledge that callback
with empty bytes. Never log clipboard text. A failed write may already have
taken effect. The adapter does not retry or switch providers.

With `peer`, implement `clipboard.available` (empty input to JSON boolean),
`clipboard.read` (empty input to raw UTF-8) and `clipboard.write` (raw UTF-8
to empty bytes). A failed or malformed probe reports false. Use the callback
status for transfer failures. Spans are borrowed only until callback return.
