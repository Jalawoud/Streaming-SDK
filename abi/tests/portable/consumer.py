"""Run the private fixture supplied by check.sh through the Python binding."""
import ctypes
import os
from pathlib import Path
import sys

from streaming_sdk import SDK

sdk = SDK(os.environ["STREAMING_ABI_LIBRARY"])
path = sys.argv[1].encode("utf-8")
owner = ctypes.create_string_buffer(path)
with sdk.open("portable", Path("config").read_bytes()) as endpoint:
    endpoint.bind_native_trusted(
        "module", "portable.library", ctypes.c_void_p(ctypes.addressof(owner)),
        len(path), owner=owner,
    )
    del owner
    for method in sys.argv[2:]:
        sys.stdout.buffer.write(endpoint.call(method, Path(method).read_bytes()))
        if method == "load":
            endpoint.unbind("module")
