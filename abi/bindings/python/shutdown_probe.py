"""Subprocess fixture. The SDK first loads on a worker which owns the endpoint."""

import atexit
import ctypes as c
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
    peer_releases = []

    def released():
        peer_releases.append((streaming_sdk._stopping, owner() is not None))

    with sdk.open("bridge", peer=peer, on_peer_release=released) as endpoint:
        del peer
        assert endpoint.call("invoke", b"ok") == b"ok"
        assert owner() is not None
        # At exit the binding must still allow the owning worker to finish
        # using and unbind native storage before retiring its callback gate.
        storage = c.create_string_buffer(b"held")
        releases = []
        endpoint.bind_native_trusted(
            "blob", "bytes", c.c_void_p(c.addressof(storage)), 4, owner=storage,
            on_release=lambda: releases.append((streaming_sdk._stopping, owner() is not None)),
        )
        ready.set()
        while not streaming_sdk._stopping:
            release.wait(0.01)
        assert endpoint.call("resource", b"blob") == b"4"
        endpoint.unbind("blob")
        assert releases == [(True, True)]  # Native cleanup precedes peer retirement.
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
            assert peer_releases == [(True, True)]
    assert peer_releases == [(True, True)]
    closed.set()


thread = threading.Thread(target=worker, daemon=True)
thread.start()
assert ready.wait(timeout=5)
