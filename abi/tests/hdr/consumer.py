"""Exercise staging and lost diagnostics against run.sh's CPU fixture."""
import ctypes as c
import gc
import json
import os
import sys
import weakref
from pathlib import Path

from streaming_sdk import SDK, SDKError

sdk = SDK(os.environ["STREAMING_ABI_LIBRARY"])
warnings = []


def peer(name, payload):
    fields = json.loads(payload)
    if name == "hdr.authorize":
        sdk.with_native_view_trusted("context", "cuda.context", check_opaque)
        return b"true"
    if name == "hdr.diagnostic":
        warnings.append(fields)
        raise SDKError(2, "diagnostic intentionally lost")
    assert fields == {"width": 20, "height": 16, "pitch": 88}
    assert name in ("hdr.produce", "hdr.consume")

    def process_image(address, length):
        # Only the test library supplies host-readable memory for these views.
        assert length == 88 * 15 + 80
        byte = c.c_ubyte.from_address(address.value)
        if name == "hdr.produce":
            byte.value = 0x34
        else:
            sys.stdout.buffer.write(bytes([byte.value]))

    kind = "cuda.rgba8" if name == "hdr.produce" else "cuda.rgb10a2"
    sdk.with_native_view_trusted("image", kind, process_image)
    return b"true"


def check_opaque(address, length):
    assert address.value and not length


def bind(ep, name, kind, size):
    block = c.create_string_buffer(max(size, 1))
    ep.bind_native_trusted(name, kind, c.c_void_p(c.addressof(block)), size, owner=block)
    return weakref.ref(block)


with sdk.open("hdr", peer=peer) as endpoint:
    context = bind(endpoint, "gpu", "cuda.context", 0)
    src = bind(endpoint, "sdr", "cuda.rgba8", 1280)
    dst = bind(endpoint, "pq", "cuda.rgb10a2", 1280)
    frame = bind(endpoint, "work", "cuda.frame", 0)
    opened = json.loads(endpoint.call("open_with_packed_buffers", Path("packed-20.json").read_bytes()))
    assert opened["Ok"]["packed"] is False
    assert opened["Ok"]["staging"] == warnings[0]
    assert warnings[0]["action"] == "Degrade"
    for name in ("gpu", "sdr", "pq"):
        endpoint.unbind(name)
    assert all(ref() is not None for ref in (context, src, dst))
    reply = endpoint.call("process_with_output", Path("frame.json").read_bytes())
    assert json.loads(reply) == {"Ok": {"pending": False}}
    endpoint.unbind("work")
    gc.collect()
    assert frame() is None
    assert json.loads(endpoint.call("retire")) == {"Ok": None}
    gc.collect()
    assert all(ref() is None for ref in (context, src, dst))
