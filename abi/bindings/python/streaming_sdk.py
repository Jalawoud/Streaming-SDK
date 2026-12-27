"""Python binding for the Streaming SDK C ABI v1. Only load trusted SDK builds."""

from __future__ import annotations

import atexit
import ctypes as c
import json
import os
import sys
import threading
import time
import weakref
from contextlib import ExitStack, contextmanager
from enum import IntEnum
from typing import Callable, Iterable


class Status(IntEnum):
    OK = 0
    INVALID = 1
    FAILED = 2
    UNSUPPORTED = 3
    BUSY = 4
    PANIC = 5


class Present(IntEnum):
    ACCEPTED = 1
    SKIPPED = 0
    FAILED = -1
    INVALID = -2
    USED = -3
    PANIC = -4


class SDKError(RuntimeError):
    """SDK diagnostic with the original numeric C status."""

    def __init__(self, code: int, message: str):
        super().__init__(message)
        self.code = code


Peer = Callable[[str, bytes], bytes]


# ctypes.string_at accepts a signed C int even on 64-bit Python.
_STRING_AT_MAX = (1 << (8 * c.sizeof(c.c_int) - 1)) - 1


class _Bytes(c.Structure):
    _fields_ = [("data", c.c_void_p), ("len", c.c_size_t)]

    @classmethod
    def wrap(cls, data: bytes) -> _Bytes:
        if not isinstance(data, bytes):
            raise TypeError("expected bytes")
        # The cast keeps the original bytes alive, including embedded NULs.
        return cls(c.cast(c.c_char_p(data), c.c_void_p), bytes.__len__(data))

    def copy(self) -> bytes:
        if not self.len:
            return b""
        if self.len > _STRING_AT_MAX:
            # Use the full buffer length. Narrowing to -1 would scan for NUL.
            return (c.c_char * self.len).from_address(self.data).raw
        return c.string_at(self.data, self.len)


_Write = c.CFUNCTYPE(None, c.c_void_p, _Bytes)
_Invoke = c.CFUNCTYPE(c.c_int32, c.c_void_p, _Bytes, _Bytes, _Write, c.c_void_p)
_Ref = c.CFUNCTYPE(None, c.c_void_p)


class _Peer(c.Structure):
    _fields_ = [
        ("version", c.c_uint32),
        ("size", c.c_uint32),
        ("context", c.c_void_p),
        ("invoke", _Invoke),
        ("retain", _Ref),
        ("release", _Ref),
    ]


class _Resource(c.Structure):
    _fields_ = [
        ("version", c.c_uint32),
        ("size", c.c_uint32),
        ("kind", _Bytes),
        ("address", c.c_void_p),
        ("len", c.c_size_t),
        ("context", c.c_void_p),
        ("retain", _Ref),
        ("release", _Ref),
    ]


_Next = c.CFUNCTYPE(c.c_int32, c.c_void_p)
_Hook = c.CFUNCTYPE(c.c_int32, c.c_void_p, _Next, c.c_void_p)


class _Registration:
    def __init__(self, owner, gated_peer, on_release):
        self.owner = owner
        self.gated_peer = gated_peer
        self.on_release = on_release
        self.refs = 1  # The caller holds one reference until open or bind returns.


# Native registrations can outlive the Python endpoint and run on worker threads.
# Pin the callbacks for exactly as long as C owns references. Never hold this
# lock when invoking or dropping user code.
_registrations: dict[int, _Registration] = {}
_lock = threading.Condition()
_stopping = False
_main_handles = {}
_services = weakref.WeakSet()
_runtimes = {}


@_Ref
def _retain(key):
    with _lock:
        _registrations[key].refs += 1


def _release(key):
    with _lock:
        registration = _registrations[key]
        registration.refs -= 1
        if registration.refs:
            return
    # Dropping a callback or owner may run Python or release the GIL.
    # Include this work in the shutdown drain without holding a lock.
    registration.on_release = None
    registration.owner = None
    with _lock:
        del _registrations[key]
        if _stopping:
            _lock.notify_all()


@_Ref
def _release_cb(key):
    # Each registration has one C retain/release pair. Dispatch here, even
    # when C releases a peer before open returns, so the native protection
    # against reentrant retirement remains active throughout cleanup.
    with _lock:
        registration = _registrations[key]
    try:
        if registration.on_release is not None:
            registration.on_release()
    except BaseException:
        pass  # Lifetime callbacks cannot propagate exceptions through C.
    finally:
        _release(key)


@contextmanager
def _register(owner, *, gated_peer=False, on_release=None):
    registration = _Registration(owner, gated_peer, on_release)
    key = id(registration)
    with _lock:
        if _stopping:
            raise RuntimeError("SDK is shutting down")
        _registrations[key] = registration
    try:
        yield key
    finally:
        _release(key)


@_Invoke
def _invoke(key, method, payload, write, writer):
    try:
        with _lock:
            callback = _registrations[key].owner
        data = _Bytes.wrap(callback(method.copy().decode(), payload.copy()))
        code = Status.OK
    except BaseException as error:
        # Never unwind through ctypes or include unexpected exception text in
        # host logs. An explicit SDKError supplies a caller-facing diagnosis.
        code, data = Status.FAILED, _Bytes.wrap(b"Python peer failed")
        if isinstance(error, SDKError):
            try:
                if isinstance(error.code, int) and error.code and -(2**31) <= error.code < 2**31:
                    code = error.code
                    data = _Bytes.wrap(str(error).encode("utf-8", "replace"))
            except BaseException:
                pass
    write(writer, data)
    return code


def _run(function, *args, reply_required=True) -> bytes:
    output = []

    @_Write
    def receive(_, span):
        try:
            output.append(span.copy())
        except BaseException as error:
            output.append(error)

    code = function(*args, receive, None)
    if len(output) > 1:
        raise RuntimeError("SDK sent multiple replies")
    if output and isinstance(output[0], BaseException):
        raise output[0]
    if code:
        message = output[0].decode("utf-8", "replace") if output else "SDK operation failed"
        raise SDKError(code, message)
    if not output and reply_required:
        raise RuntimeError("SDK sent no reply")
    return output[0] if output else b""


def _encode(value) -> bytes:
    return json.dumps(value, allow_nan=False, separators=(",", ":")).encode()


def _extension(lib, name):
    function = getattr(lib, name, None)
    if function is None:
        raise SDKError(Status.UNSUPPORTED, f"library does not provide {name}")
    return function


def _configure_extensions(lib):
    pointer = c.c_void_p
    handles = c.POINTER(pointer)
    signatures = {
        "streaming_bind_v1": [pointer, _Bytes, c.POINTER(_Resource), _Write, pointer],
        "streaming_view_v1": [_Bytes, _Bytes, c.POINTER(_Bytes)],
        "streaming_service_v1": [_Bytes, _Bytes, _Write, pointer],
        "streaming_share_v1": [pointer, _Bytes, handles, _Write, pointer],
        "streaming_open_shared_v1": [
            _Bytes, _Bytes, c.POINTER(_Peer), handles, c.c_size_t, handles, _Write, pointer
        ],
        "streaming_release_shared_v1": [pointer],
        "streaming_present_v1": [_Hook, pointer, _Next, pointer],
    }
    for name, args in signatures.items():
        function = getattr(lib, name, None)
        if function is not None:
            function.argtypes = args
            function.restype = None if name == "streaming_release_shared_v1" else c.c_int32


class Shared:
    """An opaque service exported by an endpoint. May be used across threads."""

    def __init__(self, source: Endpoint, name: str, *, _private=False):
        if _stopping:
            raise RuntimeError("SDK is shutting down")
        self._lib = source._lib
        self._release = _extension(self._lib, "streaming_release_shared_v1")
        share = _extension(self._lib, "streaming_share_v1")
        self._lock = threading.Lock()
        self._handle = c.c_void_p()
        self._users = 0
        self._closed = True
        label = _Bytes.wrap(name.encode())
        source._check()
        _run(share, source._handle, label, c.byref(self._handle), reply_required=False)
        if not self._handle:
            raise RuntimeError("SDK returned a null shared capability")
        self._closed = False
        if not _private:
            _services.add(self)

    def __reduce__(self):
        raise TypeError("capabilities cannot be copied or serialized")

    @contextmanager
    def _use(self, lib):
        # Do not hold a lock across native open. A peer may itself close or
        # reuse the service. Defer release until the last open returns.
        if lib._handle != self._lib._handle:
            raise ValueError("capability belongs to a different SDK library")
        with self._lock:
            if self._closed:
                raise RuntimeError("capability is closed")
            self._users += 1
        try:
            yield self._handle
        finally:
            with self._lock:
                self._users -= 1
                release = self._closed and not self._users
            if release:
                self._release(self._handle)

    def close(self):
        with self._lock:
            if self._closed:
                return
            self._closed = True
            release = not self._users
        if release:
            self._release(self._handle)

    def __del__(self):
        if not getattr(self, "_closed", True):
            self.close()

    def __enter__(self):
        if self._closed:
            raise RuntimeError("capability is closed")
        return self

    def __exit__(self, *_):
        self.close()


class SDK:
    """Bind to an explicitly selected shared library."""

    def __init__(self, path: str | os.PathLike):
        self._lib = lib = c.CDLL(os.fspath(path))
        lib.streaming_abi_version.argtypes = []
        lib.streaming_abi_version.restype = c.c_uint32
        if lib.streaming_abi_version() != 1:
            raise RuntimeError("expected Streaming SDK ABI v1")
        lib.streaming_open_v1.argtypes = [
            _Bytes, _Bytes, c.POINTER(_Peer), c.POINTER(c.c_void_p), _Write, c.c_void_p
        ]
        lib.streaming_open_v1.restype = c.c_int32
        lib.streaming_call_v1.argtypes = [c.c_void_p, _Bytes, _Bytes, _Write, c.c_void_p]
        lib.streaming_call_v1.restype = c.c_int32
        lib.streaming_close_v1.argtypes = [c.c_void_p]
        lib.streaming_close_v1.restype = c.c_int32
        _configure_extensions(lib)
        self._runtime = _runtime_for(self)

    def open(
        self, domain: str, config: bytes | dict = b"", peer: Peer | None = None,
        *, services: Iterable[Shared] = (), on_peer_release: Callable[[], None] | None = None,
    ) -> Endpoint:
        """Open on this thread. C calls on_peer_release() once for a retained peer."""
        return Endpoint(self, domain, config, peer, services=services, on_peer_release=on_peer_release)

    def domains(self) -> list[str]:
        """Return the domains compiled into this SDK build."""
        with self.open("bridge") as endpoint:
            return json.loads(endpoint.call("domains"))

    def _view(self, name: str, kind: str) -> _Bytes:
        view = _Bytes()
        code = _extension(self._lib, "streaming_view_v1")(
            _Bytes.wrap(name.encode()), _Bytes.wrap(kind.encode()), c.byref(view)
        )
        if code:
            raise SDKError(code, "borrowed view unavailable")
        return view

    def view_bytes(self, name: str) -> bytes:
        """Copy a bytes view granted to the current synchronous peer callback."""
        return self._view(name, "bytes").copy()

    def with_native_view_trusted(
        self, name: str, kind: str, consume: Callable[[c.c_void_p, int], None],
    ) -> None:
        """Trusted native code only. Finish all access before consume returns."""
        view = self._view(name, kind)
        address = c.c_void_p(view.data)
        try:
            consume(address, view.len)
        finally:
            address.value = None

    def service(self, method: str, payload: bytes = b"") -> bytes:
        """Invoke a service granted only to the current peer callback."""
        return _run(
            _extension(self._lib, "streaming_service_v1"),
            _Bytes.wrap(method.encode()), _Bytes.wrap(payload),
        )

    def present(
        self, hook: Callable[[Callable[[], int]], int], downstream: Callable[[], int],
    ) -> int:
        """Present synchronously. Reraise callback exceptions after C returns."""
        errors = []
        owner = threading.current_thread()

        def guarded(callback, *args):
            try:
                result = callback(*args)
                if not isinstance(result, int) or not -(2**31) <= result < 2**31:
                    return Present.INVALID
                return int(result)
            except BaseException as error:
                errors.append(error)
                return Present.FAILED

        @_Next
        def submit(_):
            return guarded(downstream)

        @_Hook
        def intercept(_, advance, token):
            def proceed():
                if threading.current_thread() is not owner or advance is None:
                    return Present.INVALID
                return advance(token)

            try:
                return guarded(hook, proceed)
            finally:
                # Expire even if the hook saved proceed or raised an exception.
                advance = token = None

        result = _extension(self._lib, "streaming_present_v1")(intercept, None, submit, None)
        if errors:
            raise errors[0]
        return result


class Endpoint:
    def __init__(
        self, sdk: SDK | _Runtime, domain: str, config: bytes | dict, peer: Peer | None,
        *, services: Iterable[Shared] = (), on_peer_release: Callable[[], None] | None = None,
    ):
        control = isinstance(sdk, _Runtime)
        if _stopping and not control:
            raise RuntimeError("SDK is shutting down")
        runtime = None if control else sdk._runtime
        self._lib = sdk._lib
        self._owner = threading.current_thread()
        self._handle = c.c_void_p()
        name = _Bytes.wrap(domain.encode())
        options = _Bytes.wrap(_encode(config) if isinstance(config, dict) else config)
        with ExitStack() as stack:
            table = None
            if on_peer_release is not None:
                if not callable(on_peer_release):
                    raise TypeError("on_peer_release must be callable")
                if peer is None:
                    raise ValueError("on_peer_release requires a peer")
            if peer is not None:
                if not callable(peer):
                    raise TypeError("peer must be callable")
                key = stack.enter_context(_register(
                    peer, gated_peer=runtime is not None, on_release=on_peer_release,
                ))
                table = _Peer(1, c.sizeof(_Peer), key, _invoke, _retain, _release_cb)
            handles = []
            for service in services:
                if not isinstance(service, Shared):
                    raise TypeError("expected a shared capability")
                if len(handles) == 65:
                    raise ValueError("at most 65 handles including runtime tokens")
                handles.append(stack.enter_context(service._use(self._lib)))
            if runtime is not None:
                # Apply the gate to every open. A peer-free endpoint can
                # acquire resources with lifetime callbacks at a later time.
                handles.append(stack.enter_context(runtime.grant._use(self._lib)))
            if handles:
                array = (c.c_void_p * len(handles))(*handles)
                _run(
                    _extension(self._lib, "streaming_open_shared_v1"),
                    name, options, table, array, len(handles), c.byref(self._handle),
                    reply_required=False,
                )
            else:
                _run(
                    self._lib.streaming_open_v1, name, options, table,
                    c.byref(self._handle), reply_required=False,
                )
        if not self._handle:
            raise RuntimeError("SDK returned a null endpoint")
        if not control and self._owner is threading.main_thread():
            _main_handles[id(self._handle)] = self._lib, self._handle

    def __reduce__(self):
        raise TypeError("endpoints cannot be copied or serialized")

    def _check(self):
        if threading.current_thread() is not self._owner:
            raise RuntimeError("use the endpoint on its opening thread")
        if not self._handle:
            raise RuntimeError("endpoint is closed")

    def share(self, name: str) -> Shared:
        """Export a trusted capability without transferring the endpoint."""
        return Shared(self, name)

    def _bind(self, name: str, resource: _Resource | None):
        bind = _extension(self._lib, "streaming_bind_v1")
        slot = _Bytes.wrap(name.encode())
        self._check()
        _run(bind, self._handle, slot, resource, reply_required=False)

    def bind_bytes(self, name: str, data: bytes):
        """Bind immutable bytes. The SDK retains the data until its final use."""
        span = _Bytes.wrap(data)
        self.bind_native_trusted(name, "bytes", c.c_void_p(span.data), span.len, owner=span)

    def bind_native_trusted(
        self, name: str, kind: str, address: c.c_void_p, length: int, *, owner: object,
        on_release: Callable[[], None] | None = None,
    ):
        """Pin a trusted resource. Optional on_release() runs once on final native
        release, on any thread, while owner is still alive. It must not raise.
        Rejection before native retention does not trigger the callback.
        """
        if not isinstance(address, c.c_void_p) or not address.value:
            raise TypeError("expected a live non-null ctypes.c_void_p")
        if not isinstance(length, int) or not 0 <= length <= sys.maxsize:
            raise ValueError("invalid resource length")
        if owner is None:
            raise TypeError("native resource requires an owner")
        if on_release is not None and not callable(on_release):
            raise TypeError("on_release must be callable")
        with _register((owner, address), on_release=on_release) as key:
            resource = _Resource(
                1, c.sizeof(_Resource), _Bytes.wrap(kind.encode()), address,
                length, key, _retain, _release_cb,
            )
            self._bind(name, resource)

    def unbind(self, name: str):
        self._bind(name, None)

    def call(self, method: str, payload: bytes = b"") -> bytes:
        name = _Bytes.wrap(method.encode())
        data = _Bytes.wrap(payload)
        self._check()
        return _run(self._lib.streaming_call_v1, self._handle, name, data)

    def call_json(self, method: str, value):
        """Use only for methods with JSON on both sides."""
        return json.loads(self.call(method, _encode(value)))

    def close(self):
        if self._handle:
            self._check()
            code = _close_handle(self._lib, self._handle)
            if code:
                raise SDKError(code, "could not close endpoint")

    def __enter__(self):
        self._check()
        return self

    def __exit__(self, *_):
        self.close()


def _close_handle(lib, handle):
    code = lib.streaming_close_v1(handle)
    if code in (Status.OK, Status.PANIC):
        _main_handles.pop(id(handle), None)
        handle.value = None
    return code


class _Runtime:
    """One native callback gate per loaded library in this interpreter."""

    def __init__(self, sdk):
        self._lib = sdk._lib
        # The control path must never be subject to its own callback gate.
        # Both capabilities outlive this thread-affine bootstrap endpoint.
        with Endpoint(self, "bridge", b"", None) as root:
            self.grant = Shared(root, "runtime", _private=True)
            self.control = Shared(root, "runtime_control", _private=True)

    def retire(self):
        with Endpoint(self, "bridge", b"", None, services=[self.control]) as bridge:
            # ctypes releases the GIL during this call so in-flight Python
            # callbacks can complete. Later calls stop on the native side.
            while True:
                try:
                    bridge.call("runtime.retire")
                    break
                except SDKError as error:
                    if error.code != Status.BUSY:
                        raise
                    # The native resource pin outlives the return through
                    # ctypes, just after the Python owner drain wakes up.
                    time.sleep(0.001)
        self.grant.close()
        self.control.close()


def _runtime_for(sdk):
    key = sdk._lib._handle
    with _lock:
        if _stopping:
            raise RuntimeError("SDK is shutting down")
        if key in _runtimes:
            return _runtimes[key]
    try:
        runtime = _Runtime(sdk)
    except SDKError as error:
        if error.code != Status.UNSUPPORTED:
            raise
        # Older v1 libraries have no gate. Their releases must be drained.
        runtime = None
    with _lock:
        if _stopping:
            raise RuntimeError("SDK is shutting down")
        return _runtimes.setdefault(key, runtime)


@atexit.register
def _shutdown():
    global _stopping
    with _lock:
        if _stopping:
            return
        _stopping = True
    # Close main-thread handles and cross-thread capabilities before waiting
    # for outstanding workers. Worker-owned handles must close on their thread.
    if threading.current_thread() is threading.main_thread():
        for lib, handle in reversed(tuple(_main_handles.values())):
            if handle:
                _close_handle(lib, handle)
    for service in list(_services):
        service.close()
    with _lock:
        # Native resource memory may still be in use. Never unpin it merely
        # because a timeout elapsed. Older libraries also need a full drain.
        _lock.wait_for(lambda: all(r.gated_peer for r in _registrations.values()))
    for runtime in _runtimes.values():
        if runtime is not None:
            runtime.retire()
    # Native retirement performs the outstanding peer releases. An open
    # already in progress can still own its temporary Python reference.
    with _lock:
        _lock.wait_for(lambda: not _registrations)
    _runtimes.clear()
