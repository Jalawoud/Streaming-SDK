# Network domain

Open `network` once per plugin. The trusted host must own the endpoint,
install its own callback and keep it separate from any guest implementation.
Native code runs with the process's privileges. For process isolation run an
SDK worker under the platform sandbox and use worker mode.

## Provisioning

The default configuration `{}` creates a host broker. Without a peer it
grants nothing. At open the trusted loader receives `network.grants` with
`{}` and returns its verified plugin identity and exact grants, for example

```json
{
  "plugin": "preview",
  "tcp": ["127.0.0.1:9001"],
  "udp": ["127.0.0.1:9002"],
  "listeners": [{"bind":"127.0.0.1:9003","peers":["127.0.0.1"]}],
  "rtsp": [{"bind":"127.0.0.1:8554","peers":["127.0.0.1"]}]
}
```

All four lists default to empty. Use only operator-approved policy for this
reply. Never forward a plugin-supplied grant list. The SDK's
`PluginNetwork` checks each open and the source IP of each accepted
connection. Close the endpoint to retire all grants and active handles.
Reopen with new policy to change them. Each endpoint has its own audit
sequence and in-memory history.

On Linux and Windows, open with `{"worker":true}` and no peer to use
`StreamingSender` over the inherited SDK worker channel. The host holds
the sockets and authorizes each destination. This mode supports
`connect_tcp`, `connect_udp`, `send`, `recv`, `try_recv` and `close`.
Receive requires broker support. Use on the active SDK call thread when
the host requires scoped opens.

## Calls

Control messages are UTF-8 JSON. Send raw bytes and receive raw bytes
where indicated. Substitute the returned decimal ID for N in methods
such as `send.1`. IDs belong to a single endpoint and are never reused.
Operations are synchronous.

| Method | Input | Result |
| --- | --- | --- |
| `connect_tcp`, `connect_udp`, `listen_tcp`, `serve_rtsp` | `{"address":"127.0.0.1:8554","purpose":"Preview controls"}` | Handle result |
| `accept.N` | Empty | Blocking TCP listener returns a handle result |
| `into_polling.N` | Empty | Converts a TCP listener in place, returns null. Failure consumes the listener |
| `try_accept.N` | Empty | Polling TCP or RTSP listener returns a handle result or `{"status":"idle"}` |
| `send.N` | Raw bytes | JSON byte count. Handle partial TCP writes |
| `flush.N` | Empty | Host TCP flush returns null |
| `recv.N`, `try_recv.N` | JSON integer from 1 to 65535 | Raw bytes. Zero length means TCP EOF or one empty UDP datagram. Only workers support `try_recv` |
| `serve_next.N` | Empty | One RTSP exchange, described below |
| `close.N` | Empty | Releases one handle, returns null |
| `audit` | Empty | Latest 256 local records with audit_id, plugin, reason and purpose |

A handle result contains `status` equal to `ok`, an integer `id`, and
`local` and `peer` socket addresses (null if unavailable). Only literal
addresses are accepted. Purpose must be single-line text, 1 to 256 bytes
after trimming. Do not include sensitive data.

Check the ABI return code, then the JSON status. Network decisions on
open, accept and serve return `denied` with the registered `reason` and
`audit_id`, or `io` with `audit_id` and a host `kind` or worker `message`.
A missing worker channel returns `unavailable` with `reason`. These
decisions apply to the current operation only. Transfer errors use
`STREAMING_FAILED` with a JSON diagnostic containing `status` equal to
`io`, the Rust I/O `kind` (including `WouldBlock`) and nullable `os_code`.

## RTSP handler

An accepted RTSP handle invokes the trusted loader's `network.rtsp_reply`
callback during `serve_next.N`. Input contains `id`, `method`, `target`,
`cseq`, `headers` as ordered name/value pairs, and `body` as a byte array.
Return a response such as `{"headers":[["Public","OPTIONS"]],"body":[]}`.
Both fields are optional. The SDK bounds headers and body, supplies the
success status, CSeq and length, and rejects framing overrides.

A completed exchange returns `{"status":"ok"}`. Clean end returns
`{"status":"eof"}` without invoking the handler. On a failed or invalid
callback the host sends an empty successful reply and returns `degraded`
with a reason and effect. A transport failure takes precedence.
