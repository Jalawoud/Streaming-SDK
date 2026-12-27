"""Subprocess fixture. The SDK first loads on a worker which owns the endpoint."""

import atexit
import os
import threading
import weakref


ready = threading.Event()
release = threading.Event()
closed = threading.Event()


# Registered before importing the SDK. This runs after its atexit fence.
@atexit.register
def check_shutdown():
    release.set()
    thread.join(timeout=5)
    if closed.is_set() and not streaming_sdk._registrations:
        print("worker closed safely after retirement", flush=True)


import streaming_sdk


def worker():
    sdk = streaming_sdk.SDK(os.environ["STREAMING_ABI_LIBRARY"])
    calls = []

    def peer(method, data):
        calls.append(method)
        return data

    owner = weakref.ref(peer)
    with sdk.open("bridge", peer=peer) as endpoint:
        del peer
        assert endpoint.call("invoke", b"ok") == b"ok"
        assert owner() is not None
        # At exit the binding must still allow the owning worker to finish
        # using and unbind native storage before retiring its callback gate.
        endpoint.bind_bytes("blob", b"held")
        ready.set()
        while not streaming_sdk._stopping:
            release.wait(0.01)
        assert endpoint.call("resource", b"blob") == b"4"
        endpoint.unbind("blob")
        if sdk._runtime is not None:
            # Hold a peer past the atexit fence. Its final release must have
            # run, and it must not be possible to invoke it again.
            assert release.wait(timeout=8)
            try:
                endpoint.call("invoke", b"expired")
            except streaming_sdk.SDKError:
                pass
            else:
                raise AssertionError("retired peer was still reachable")
            assert calls == ["invoke"]
            assert owner() is None
    closed.set()


thread = threading.Thread(target=worker, daemon=True)
thread.start()
assert ready.wait(timeout=5)
