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
Reopen with new policy to change them. By default each endpoint has its own audit
sequence and in-memory history.

On a trusted host, use `streaming_share_v1` with the name `network` on a
host network or component-only admission endpoint. Pass the resulting owner to
`streaming_open_shared_v1` when opening another network endpoint. It retains
the original authority, audit recorder and publication callbacks until the
last owner and consumer close. Only share among hosts entitled to read
that entire audit history. Each new endpoint still calls its own
`network.grants` and creates a new plugin capability. Sockets and grants
stay with the original endpoint. Worker endpoints cannot import or export
this authority. See [admission](admission.md) to bind plugin identity to
an existing admission endpoint.

To opt a listener into private IPv4 subnet admission, add `"lan":true`
to that element of `listeners` or `rtsp`. Exact peer grants remain
independent. For TCP use `clients` to restrict eligible subnets to
those containing a selected address. An empty list permits no subnets.
The trusted `network.netmask` callback receives the accepted socket's
local IPv4 address as a JSON string and returns its live mask as a JSON
string or null. Missing, malformed and unsuitable masks grant nothing.
The SDK applies the subnet checks on every accept.

On Linux and Windows, open with `{"worker":true}` and no peer to use
`StreamingSender` over the inherited SDK worker channel. The host holds
the sockets and authorizes each destination. This mode supports
`connect_tcp`, `connect_udp`, `send`, `flush`, `recv`, `try_recv` and `close`.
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
| `connect_tcp_with`, `connect_udp_with` | Same address and purpose | Granted connection through a trusted host factory |
| `listen_persistent_tcp` | Same address and purpose | Listener with per-I/O timeouts for long-lived device sessions |
| `upgrade_tcp.N` | Empty | Promote an admitted request stream after trusted host approval |
| `accept.N` | Empty | Blocking TCP listener returns a handle result |
| `into_polling.N` | Empty | Converts a TCP listener in place, returns null. Failure consumes the listener |
| `try_accept.N` | Empty | Polling TCP or RTSP listener returns a handle result or `{"status":"idle"}` |
| `send.N` | Raw bytes | JSON byte count. Handle partial TCP writes |
| `flush.N` | Empty | Flush host TCP or a worker sender, returning null. Worker sends already wait for a host acknowledgement |
| `recv.N`, `try_recv.N` | JSON integer from 1 to 65535, or 0 for workers | Raw bytes. With a positive limit, zero length means TCP EOF or one empty UDP datagram. Only workers support `try_recv` |
| `serve_next.N` | Empty | One RTSP exchange, described below |
| `close.N` | Empty | Releases one handle, returns null |
| `audit` | Empty | Recent authority records (default capacity 256) with audit_id, plugin, reason and purpose |
| `rtsp.header` | JSON array of name and value | SDK-validated pair |
| `rtsp.is_token` | JSON string | Boolean |
| `rtsp.response` | Structured reply | Validated headers and byte array body |
| `worker.serve` | Empty | Serve a private worker channel until EOF, returning null |

A zero-capacity worker TCP read returns empty bytes without reading the
connection. It gives no EOF information. A zero-capacity worker UDP read
consumes one datagram. An empty datagram succeeds and a larger one is
discarded with `InvalidData`. An idle `try_recv` still reports `WouldBlock`.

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

## Trusted host transport callbacks

For `connect_tcp_with` and `connect_udp_with` the host invokes
`network.tcp_open` or `network.udp_open` only after grant approval.
Inputs include `address`, trimmed `purpose` and the proposed connection
`id`. Open exactly that authorized peer and associate the transport with
the id for this endpoint. Return empty bytes for TCP or the bound local
socket address as a JSON string for UDP. Dispose of any resources on
factory failure. A callback failure during open receives an audited I/O
outcome. The callbacks for `network.recv.N`, `network.send.N` and
`network.flush.N` have the same inputs as their methods. Return raw bytes,
a JSON count or an empty acknowledgement, respectively. Counts must fit
the provided buffer. Release the transport on `network.close.N` and
reclaim leftovers when the host's callback registration retires.

Before an explicit `upgrade_tcp.N`, the trusted host receives
`network.authorize_upgrade` with the JSON ID. Return true only after
authenticating and authorizing that established connection. The SDK
accepts only an ordinary listener's request stream and permits a single
transition from request deadlines to idle timeouts.

On Linux and Windows, the host calls `worker.serve` on a dedicated
endpoint for one authorized worker. The trusted loader supplies
`network.worker.read`, `network.worker.write` and `network.worker.flush`
using the same contracts as receive, send and flush. Pair both directions
to the same worker. Linux can use one private Unix stream for both.
The SDK's `serve_split` handles framing, calls the provisioned network
for each open and releases the worker sockets on disconnect. The worker
transport polls reads once so an idle handle cannot hold up the others.
Use this endpoint for a single worker's fixed grants. For grants scoped
to individual calls use the package manager's session graph and its
worker lifetime checks. Never send
Internet socket descriptors to the worker.

## RTSP handler

An accepted RTSP handle invokes the trusted loader's `network.rtsp_reply`
callback during `serve_next.N`. Input contains `id`, `method`, `target`,
`cseq`, `headers` as ordered name/value pairs, and `body` as a byte array.
During this callback, call `streaming_service_v1` with `header` and a JSON
header name for case-insensitive lookup. It returns the first matching
value or null. The service expires when the callback returns.
Return a response such as `{"headers":[["Public","OPTIONS"]],"body":[]}`.
Both fields are optional. The SDK bounds headers and body, supplies the
success status, CSeq and length, and rejects framing overrides.

A completed exchange returns `{"status":"ok"}`. Clean end returns
`{"status":"eof"}` without invoking the handler. On a failed or invalid
callback the host sends an empty successful reply and returns `degraded`
with a reason and effect. A transport failure takes precedence.
