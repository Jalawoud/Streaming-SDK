import ctypes as c
import os
from pathlib import Path
import sys
import threading
import time
from streaming_sdk import SDK, SDKError


writer = threading.Lock()


def record(method, data):
    with writer:
        sys.stdout.buffer.write(f"{method} {len(data)}\n".encode() + data)
        sys.stdout.buffer.flush()


def steps(methods):
    if not os.getenv("STREAMING_TEST_INTERACTIVE"):
        yield from enumerate(methods)
        return
    while True:
        record("@ready", b"")
        if not (index := sys.stdin.buffer.read(1)):
            return
        yield index[0], methods[index[0]]


def peer(method, data):
    record(method, data)
    reply = Path(f"reply{next(sequence)}").read_bytes()
    if method == "hooks.enter.wrap":
        record("hooks.next", sdk.service("hooks.next", data))
    elif method == "portable.prepare":
        query = Path("portable-service").read_bytes()
        if query:
            record("portable.invoke", sdk.service("portable.invoke", query))
    return reply


class Slot(c.Structure):
    _fields_ = [("name", c.c_char_p), ("kind", c.c_char_p), ("address", c.c_void_p),
                ("length", c.c_size_t)]


def bind_resources(endpoint):
    host = c.CDLL(str(Path("peer_fixture.dll" if os.name == "nt" else "libpeer_fixture.so").resolve()))
    host.peer_slot.argtypes = [c.c_size_t]
    host.peer_slot.restype = c.POINTER(Slot)
    i = 0
    while slot := host.peer_slot(i):
        item = slot.contents
        endpoint.bind_native_trusted(item.name.decode(), item.kind.decode(),
                                     c.c_void_p(item.address), item.length, owner=host)
        i += 1


if os.name == "nt":
    # Keep the search handles alive until the consumer releases its last owner.
    dll_dirs = [os.add_dll_directory(p) for p in
                os.environ.get("STREAMING_PEER_DLL_DIRS", "").split(os.pathsep) if p]
sdk = SDK(os.environ["STREAMING_ABI_LIBRARY"])
sequence = iter(range(sys.maxsize))
control = os.getenv("STREAMING_TEST_CONTROL_METHOD")
ticket = b'{"cancellation":true}'
callback = None if "STREAMING_TEST_NO_PEER" in os.environ else peer
with sdk.open(sys.argv[1], Path("config").read_bytes(), peer=callback) as endpoint:
    if os.getenv("STREAMING_TEST_RESOURCES"):
        bind_resources(endpoint)
    for i, method in steps(sys.argv[2:]):
        try:
            data = Path(f"request{i}").read_bytes()
            if method.startswith("@share."):
                with endpoint.share(method.removeprefix("@share.")):
                    result = b""
            elif method == control:
                with sdk.open(sys.argv[1], ticket) as controller:
                    result = controller.call(method, data)
            else:
                result = endpoint.call(method, data)
            if method == "prepare_launch":
                ticket = result
            while not result and method == os.getenv("STREAMING_TEST_WAIT_METHOD"):
                time.sleep(0.001)
                result = endpoint.call(method, data)
            record(method, result)
        except SDKError as failure:
            record(method, str(failure).encode())
            record("!error", str(failure.code).encode())
