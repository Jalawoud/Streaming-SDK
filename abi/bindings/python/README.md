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

Run the conformance suite from this directory with a build containing
`bridge` and `state`.

```sh
STREAMING_ABI_LIBRARY=/absolute/path/libstreaming_abi.so python3 -B -m unittest -v test_streaming_sdk
```

Set `STREAMING_VECTORS` to the shared TSV file to run additional
cross-language checks. Each row opens a new endpoint and compares the
response byte for byte.
