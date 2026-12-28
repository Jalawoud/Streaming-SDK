# Discover and share the SDK

Open `bridge` with an empty configuration. All method names and requests below
are local to this endpoint. See the [contract table](contracts/bridge.tsv) and
[C and Rust examples](README.md#try-the-same-request-in-c-and-rust).

| Method | Request | Reply |
| --- | --- | --- |
| `domains` | Empty | A JSON array of domain names in this build |
| `catalog` | Domain name as unquoted UTF-8 | The UTF-8 contract table in declaration order, filtered by linked role for `managers` and `keymap` |
| `constants` | Empty or a UTF-8 path prefix | A JSON object of [public values](constants.md) |
| `echo` | Any bytes | The original bytes |
| `set`, `get` | Bytes for `set`, empty for `get` | `set` replaces the stored bytes and returns empty, `get` copies the current bytes |
| `resource` | UTF-8 slot name | JSON byte length of a bound `bytes` resource |
| `invoke`, `borrow`, `scoped` | Any bytes | The peer's synchronous reply |

Each contract row has four tab-separated fields followed by a newline. They
give the operation, request format, reply format and description. `@open` is
the configuration and `@share.NAME` declares a capability export. Use
`streaming_share_v1` with `NAME` to obtain that service. A trailing `*`
denotes a suffix supplied by the caller. The table describes the protocol.
Provider support, OS, permissions and session state can limit a particular call.

## Callbacks

The three peer methods pass their own name and request to the registered peer.
During `borrow` and `scoped` the peer may read the `payload` view of kind
`bytes`. During `scoped` it can also call `streaming_service_v1` with the
`echo` service and an arbitrary payload. Both rights expire when that callback
returns. The [Rust example](bindings/rust/README.md#resources-and-callback-services)
demonstrates a borrowed view and a call back into the SDK.

## Cross-thread access

Share `store`, then open another bridge with that service. The handles have
independent peers and owners and see the same stored value, even after the
source closes. Each application must release its share after the last open.
Only grant services explicitly authorized for the recipient.

A hosted language can export `runtime` to gate callbacks on endpoints opened
with that service. For final shutdown, close the application endpoints and
release native resources first. Call `runtime.retire` with no input on the
source bridge or on a bridge opened with its separate `runtime_control`
service. Keep the runtime and callback data alive until it succeeds. The call
drains active invocations, releases gated registrations and prevents future
callback entry. If it returns `STREAMING_BUSY`, finish releasing pinned objects
or leave the active callback before retrying. The
[shared-service header](include/streaming_shared.h) defines the limits.
Python manages its private shutdown gate automatically.
