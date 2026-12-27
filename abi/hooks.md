# Ordered hooks

Open domain `hooks` with a peer. Each handle owns one host SDK `SendHooks`
stack by default. Set `"thread_local":true` when opening to select the
SDK's thread-affine `Hooks` stack. Appended groups inherit the stack type
and cannot change it. Both types follow the C ABI's thread and callback
lifetime rules. The host selects trusted plugins and callback names. A name never
confers access to another provider. All callbacks run synchronously on the
calling thread. Keep handlers and guard checks bounded.

Use `{}` to call the provider directly or supply a group like this.

```json
{
  "handlers": [
    {"kind":"before","name":"timing"},
    {"kind":"push_named","name":"filter","plugin":"image-editor"},
    {"kind":"after","name":"metrics"}
  ],
  "guard":"approved"
}
```

The first handler is outermost. `push` omits the `plugin` field. For
`push_named`, the host binds the plugin's trace identity. Names must
pass the SDK launch identifier check.

| Operation | Input | Output |
| --- | --- | --- |
| `run` | Arbitrary bytes | Completion frame |
| `append` | Another group as JSON | JSON `null` |
| `guard` | JSON string naming a predicate | JSON `null` |
| `len`, `is_empty` | Empty | JSON number or boolean |
| `lost` | Empty | JSON count of failed observer and guard calls |

A group may include its own optional guard. A later `guard` call also
restricts every handler registered so far. Predicates compose in registration
order and run immediately before each handler. Future groups have independent
permissions. A malformed group leaves the stack unchanged. Each stack allows
up to 32 handlers and 32 additional guard operations to bound recursion.

## Peer protocol

Use the identifier in place of `NAME`. Byte tags below are single numeric
bytes, with no leading length. Empty means zero bytes.

| Callback | Input | Reply |
| --- | --- | --- |
| `hooks.guard.NAME` | Empty | Byte 1 to permit or 0 to skip |
| `hooks.before.NAME` | Current input | Empty |
| `hooks.enter.NAME` | Current input | Forward or replace command |
| `hooks.provider` | Final input | Completion frame |
| `hooks.leave.NAME` | Observed result | Empty to preserve it or a replacement completion frame |
| `hooks.after.NAME` | Observed result | Empty |

An empty enter reply forwards the original input. A leading 0 forwards the
remaining bytes as the new input. A leading 1 returns the following completion
frame immediately and skips that handler's leave callback. Only the host
owns the continuation. Each forward consumes it exactly once.
Inner handlers receive the request last and observe the reply first.

For synchronous wrapping, an enter callback may instead call
`streaming_service_v1` with method `hooks.next` and the exact bytes to
forward. The service returns the observed result. It is available once on
the calling thread, only during that enter callback. An inner hook gets its
own continuation. Observers, guards and the provider cannot invoke one.
Once the service has run, return empty to keep the result or byte 1 plus a
completion frame to replace it. The host skips the separate leave callback.
The host rejects a second forward and propagates a bridge failure even if
the handler tries to replace it. An explained provider failure in an observed
result can still be recovered with an explained fallback.

An observed result is byte 0 followed by delivered bytes, byte 1 for idle,
or byte 2 for failed. A completion frame starts with a compact JSON header,
then one LF byte, then any binary payload. A successful reply delivering
the bytes `hello` looks like this.

```text
{"result":"data","decision":{"disposition":"Fulfilled"}}
hello
```

Use `idle` or `failed` in place of `data` for an empty result and still
include the LF. A failed operation carries a valid SDK decision with action
`FailOperation`. A failed operation can cross the ABI successfully. Check
the frame's result as well as the ABI status.

The SDK compares data, idle and failed outcomes when forwarding decisions.
A transparent wrapper preserves downstream explanations and audit IDs.
Recovery needs its own explanation. Missing, malformed or contradictory
decisions fail the call. A callback error or malformed command aborts dispatch,
except that a guard error skips the handler and a read-only observer error
leaves the operation intact. Check `lost` for these two cases.

The generic stack carries owned byte buffers. Use the provider-specific
interfaces for typed frames, media descriptors and device handles. The
[audio adapter](audio.md) wraps each opened audio stream with `AudioHooks`.
The [capture adapter](capture.md) wraps the typed capture and video providers
used by `native.pipeline`.

## Example

This Python peer reverses an input, forwards the transformed bytes to the
provider and observes the binary reply. Set `STREAMING_ABI_LIBRARY` to the
absolute library path and add `bindings/python` to `PYTHONPATH`.

```python
import os
from streaming_sdk import SDK

sdk = SDK(os.environ["STREAMING_ABI_LIBRARY"])
header = b'{"result":"data","decision":{"disposition":"Fulfilled"}}\n'

def peer(name, data):
    if name == "hooks.enter.reverse":
        return b"\0" + data[::-1]
    if name == "hooks.provider":
        return header + data
    if name == "hooks.leave.reverse":
        assert data == b"\0\xff\0"
        return b""
    raise ValueError(name)

group = {"handlers": [{"kind": "push", "name": "reverse"}]}
with sdk.open("hooks", group, peer=peer) as stack:
    assert stack.call("run", b"\0\xff") == header + b"\xff\0"
```
