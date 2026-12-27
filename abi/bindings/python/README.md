# Python

Use Python 3.10+ with the standard library's ctypes. Put this directory on
`PYTHONPATH` and supply a trusted absolute path to the SDK shared library.
The binding passes all domains and methods through to the loaded C ABI.

```python
import os
from streaming_sdk import SDK

sdk = SDK(os.environ["STREAMING_ABI_LIBRARY"])
print(sdk.domains())
with sdk.open("state", {}) as endpoint:
    path = {"area": "temporary", "name": "x"}
    endpoint.call_json("files.write", dict(path, data=[0, 255, 42]))
    print(endpoint.call_json("files.read", path))

def peer(method: str, data: bytes) -> bytes:
    return data[::-1]

with sdk.open("bridge", peer=peer) as endpoint:
    assert endpoint.call("invoke", b"\x00\xff") == b"\xff\x00"
```

Use `call` for binary methods. Inputs and results are copied as bytes.
Use `call_json` for methods that both accept and return JSON. The configuration
passed to `open` can be a dict or raw bytes. SDK failures raise `SDKError`
with numeric `code` and the SDK message.

Use a context manager or explicitly call `close()` on the opening thread.
All operations on that endpoint must run on that thread. Native registrations
retain the peer until released. A peer can run concurrently on SDK threads.
Complete callbacks synchronously without reentering the endpoint. To return
an error to the SDK, raise `SDKError` with a nonzero code and a safe message.
Unexpected exceptions return a generic failure. Shut down callback producers
and close endpoints before Python exits.

Use `sdk.open(domain, peer=peer, on_peer_release=cleanup)` to learn when
the SDK releases that registration. This also works with `services=`.
The SDK calls `cleanup()` once for a retained peer, even if opening fails
after retention. A failure before retention triggers no notification.
Cleanup can run on any thread, during open, after close, or when a runtime
retires the peer. The binding keeps the peer alive until cleanup returns
and suppresses exceptions at the C boundary. Finish synchronously without
waiting for retirement. A nested `runtime.retire` returns `Status.BUSY`.

## Interpreter shutdown

Close each endpoint on the thread that opened it. Stop callback producers
and join workers before interpreter shutdown. Close exported services and
release native resource pins, including any held by other endpoints.
The binding waits for outstanding native resource releases because a timeout
could free memory still in use. An abandoned worker handle or a blocked
callback can therefore prevent shutdown.

The binding automatically adds a private callback runtime to every open on
libraries supporting it. At Python exit it closes outstanding main-thread
handles and shared services, then retires callbacks through a fresh bridge.
The native side drains active calls and prevents late worker callbacks from
entering a finalized interpreter. The runtime control capability stays
private. No manual retirement is required. Older libraries lack this fence
and must complete every pending callback and release before shutdown.

## Resources and callbacks

`bind_bytes` registers an immutable byte string using the resource kind
`bytes`. Replace a registration by binding the same name again. Unbind
or close the endpoint when done. Owners stay pinned until the SDK
releases the last use, which may happen on a worker after close.

```python
def inspect_frame(method, data):
    frame = sdk.view_bytes("payload")
    return sdk.service("echo", frame)

with sdk.open("bridge", peer=inspect_frame) as endpoint:
    endpoint.bind_bytes("blob", b"\x00\xff")
    assert endpoint.call("resource", b"blob") == b"2"
    endpoint.unbind("blob")
    assert endpoint.call("scoped", b"frame") == b"frame"
```

`view_bytes` copies a view granted to the synchronous callback. Only call
`service` inside the callback receiving that grant, on the same thread.
Available methods and views depend on the particular domain and event.

**Trusted native integrations only.** Use
`endpoint.bind_native_trusted(name, kind, address, length, owner=owner)`
with a non-null `ctypes.c_void_p` and a byte count (zero for an opaque
handle). Never construct a pointer, callback table or owner from request
data. Keep the resource, associated code, and device state alive through
the owner's last release. The application guarantees type, bounds,
alignment, synchronization and safe release on any thread. To borrow
a native resource, call `sdk.with_native_view_trusted(name, kind, consume)`.
The synchronous consumer receives a `ctypes.c_void_p` and length. Finish
all native work inside the consumer. Never retain, transfer, close, or
rebind a borrowed address.

Pass `on_release=owner.close` to `bind_native_trusted` for a dedicated
owner that needs explicit cleanup. The binding calls this zero-argument
function once after the last native use of that registration, while
`owner` is still alive. If validation fails before the SDK retains the
resource, cleanup stays with the caller. The callback can run on any
thread, including after endpoint close or during interpreter shutdown.
Keep it synchronous and handle errors locally. The binding suppresses
exceptions at the C boundary and waits for cleanup before retiring Python
callbacks. Give each registration its own reference when sharing a resource.

## Shared capabilities

```python
with sdk.open("bridge") as source:
    source.call("set", b"initial")
    store = source.share("store")

with store, sdk.open("bridge", services=[store]) as other:
    assert other.call("get") == b"initial"
```

Share only with trusted callers. Pass the capability object directly to
`open` on any thread. Each new endpoint belongs to its opening thread.
The caller may close the capability after opening the consumers. Existing
opens keep their own references. Neither peers nor permissions transfer
implicitly. Each open accepts up to 64 ordinary services and at most 65
handles including explicit callback runtime tokens. The binding appends a
private shutdown token separately. Supply one service of each type unless the
domain documents a collection. Runtime tokens must be distinct.

## Presentation

```python
from streaming_sdk import Present

result = sdk.present(lambda proceed: proceed(), lambda: Present.ACCEPTED)
assert result == Present.ACCEPTED
```

Capture your frame in the callbacks. Both return a `Present` status or
negative error code. Skip submission by returning `Present.SKIPPED`
without calling `proceed`. The hook can inspect and override the result.
A second call returns `Present.USED`. Calls outside the hook or from another
thread return `Present.INVALID`. Python callback exceptions surface after
the C function returns.

## Tests

Run the conformance suite from this directory with a build containing
`bridge`, `desktop`, `diagnostics`, and `state`.

```sh
STREAMING_ABI_LIBRARY=/absolute/path/libstreaming_abi.so python3 -B -m unittest -v test_streaming_sdk
```

Set `STREAMING_VECTORS` to the shared TSV file to run additional
cross-language checks. Each row opens a new endpoint and compares the
response byte for byte.
