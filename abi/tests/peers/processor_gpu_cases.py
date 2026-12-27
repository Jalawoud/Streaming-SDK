"""Opt-in tests for the Linux single-frame DMA-BUF transport."""
from contextlib import contextmanager, ExitStack
import ctypes as c
import json
from mmap import mmap, MAP_SHARED, PROT_READ, PROT_WRITE
import os
import select
import socket
import subprocess
import sys
from pathlib import Path

SHAPE = dict(width=64, height=64)
SIZE = SHAPE["width"] * SHAPE["height"] * 4
PATTERN = bytes((i * 31 + 3) % 256 for i in range(SIZE))
INVERTED = bytes(v ^ 255 for v in PATTERN)


def _check(result, function, arguments):
    if result < 0:
        raise OSError(c.get_errno(), function.__name__)
    return result


native = c.CDLL("./libpeer_gpu.so", use_errno=True)
native.allocate_linear.argtypes = [c.c_int, c.c_uint64]
native.sync_access.argtypes = [c.c_int, c.c_int, c.c_int]
native.export_fence.argtypes = [c.c_int]
for function in (native.allocate_linear, native.sync_access, native.export_fence):
    function.errcheck = _check


def _access(fd, data=None):
    write = data is not None
    with mmap(fd, SIZE, MAP_SHARED, PROT_WRITE if write else PROT_READ) as surface:
        native.sync_access(fd, write, False)
        try:
            if not write:
                return surface[:]
            surface[:] = data
        finally:
            native.sync_access(fd, write, True)


def _fence(fd):
    fence = native.export_fence(fd)
    try:
        assert os.readlink(f"/proc/self/fd/{fence}") == "anon_inode:sync_file"
        assert select.select([fence], [], [], 2)[0] == [fence]
        return fence
    except BaseException:
        os.close(fence)
        raise


@contextmanager
def surfaces():
    """Each call grants one input and one initially blank output, never reused."""
    with ExitStack() as stack:
        name = os.environ["STREAMING_TEST_I915_NODE"]
        device = os.open(name, os.O_RDWR | os.O_CLOEXEC | os.O_NOFOLLOW)
        try:
            def allocate(data):
                fd = native.allocate_linear(device, SIZE)
                stack.callback(os.close, fd)
                _access(fd, data)
                fence = _fence(fd)
                stack.callback(os.close, fence)
                return dict(fd=fd, fence=fence)

            source, target = allocate(PATTERN), allocate(bytes(SIZE))
        finally:
            os.close(device)
        assert _access(source["fd"]) == PATTERN
        assert _access(target["fd"]) == bytes(SIZE)
        request = dict(input=source, output=target, sequence=23, timestamp_ns=200, timeout_ms=5000)
        yield request, (source["fd"], source["fence"], target["fd"], target["fence"])
        assert _access(source["fd"]) == PATTERN
        assert _access(target["fd"]) == INVERTED


def _serve():
    """Process exactly one frame through the public worker-side API."""
    sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "bindings/python"))
    from streaming_sdk import SDK

    sdk = SDK(os.environ["STREAMING_ABI_LIBRARY"])
    calls = []
    fence = None

    def peer(name, payload):
        nonlocal fence
        calls.append(name)
        if name == "processor.start":
            assert json.loads(payload) == SHAPE
        elif name == "processor.frame":
            frame = json.loads(payload)
            assert frame["sequence"] == 23 and frame["timestamp_ns"] == 200
            assert frame["input"] != frame["output"]

            def source(address, size):
                assert size == 0 and address.value == frame["input"] + 1
                data = _access(address.value - 1)
                assert data == PATTERN

                def target(destination, size):
                    nonlocal fence
                    assert size == 0 and destination.value == frame["output"] + 1
                    _access(destination.value - 1, bytes(v ^ 255 for v in data))
                    fence = _fence(destination.value - 1)

                sdk.with_native_view_trusted("output", "dmabuf.fd", target)

            sdk.with_native_view_trusted("input", "dmabuf.fd", source)
            return json.dumps(fence).encode()
        else:
            assert name == "processor.cleanup" and payload == b"" and fence is not None
            os.close(fence)
            fence = None
        return b""

    with sdk.open("capture", peer=peer) as endpoint:
        response = endpoint.call("processor.serve")
        assert response == b""
    assert calls == ["processor.start", "processor.frame", "processor.cleanup"]
    assert fence is None


def completed(raw):
    reply = json.loads(raw)
    return (reply["decision"] == {"disposition": "Fulfilled"}
            and type(reply["fence"]) is int and reply["fence"] >= 0)


def run(Scenario):
    # Pass only the socket to the worker. It must receive its frame descriptors
    # from the SDK itself. Retire before reading back or freeing the surfaces.
    grant = dict(level="user", revision=3, operations=[
        dict(interface="vibeshine.worker", major=1, operation="process")])
    env = dict(os.environ, VIBESHINE_EFFECTIVE_GRANTS=json.dumps(grant))
    env.pop("STREAMING_TEST_I915_NODE", None)
    if "STREAMING_PROFILE_DIR" in env:
        env["LLVM_PROFILE_FILE"] = str(Path.cwd() / "processor-worker-%p-%m.profraw")
    with surfaces() as (request, fds):
        host, worker = socket.socketpair()
        command = [sys.executable, "-B", __file__]
        with host, worker, subprocess.Popen(command, stdin=worker, env=env) as child:
            worker.close()
            try:
                s = Scenario("capture")
                s.call("processor.open", dict(socket=host.fileno(), format=SHAPE, timeout_ms=5000))
                s.peer("processor.active", reply=True)
                s.peer("processor.active", reply=True)
                s.call("processor.process", request, completed)
                s.call("cleanup")
                s.error("processor.process", request, diagnostic=b"processor is not open")
                s.run(subset=True, pass_fds=(*fds, host.fileno()))
                host.close()
                assert child.wait(timeout=5) == 0
            finally:
                if child.poll() is None:
                    child.kill()


if __name__ == "__main__":
    _serve()
