"""Python binding for the Streaming SDK C ABI v1. Only load trusted SDK builds."""

from __future__ import annotations

import ctypes as c
import json
import os
import threading
from enum import IntEnum
from typing import Callable


class Status(IntEnum):
    OK = 0
    INVALID = 1
    FAILED = 2
    UNSUPPORTED = 3
    BUSY = 4
    PANIC = 5


class SDKError(RuntimeError):
    """SDK diagnostic with the original numeric C status."""

    def __init__(self, code: int, message: str):
        super().__init__(message)
        self.code = code


Peer = Callable[[str, bytes], bytes]


class _Bytes(c.Structure):
    _fields_ = [("data", c.c_void_p), ("len", c.c_size_t)]

    @classmethod
    def wrap(cls, data: bytes) -> _Bytes:
        if not isinstance(data, bytes):
            raise TypeError("expected bytes")
        # The cast keeps the original bytes alive, including embedded NULs.
        return cls(c.cast(c.c_char_p(data), c.c_void_p), bytes.__len__(data))

    def copy(self) -> bytes:
        return c.string_at(self.data, self.len) if self.len else b""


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


class _Registration:
    def __init__(self, callback: Peer):
        self.callback = callback
        self.refs = 1  # The caller holds one reference until open returns.


# Native registrations can outlive the Python endpoint and run on worker threads.
# Pin the callbacks for exactly as long as C owns references. Never hold this
# lock when invoking or dropping user code.
_peers: dict[int, _Registration] = {}
_lock = threading.Lock()


@_Ref
def _retain(key):
    with _lock:
        _peers[key].refs += 1


def _release(key):
    with _lock:
        registration = _peers[key]
        registration.refs -= 1
        if registration.refs == 0:
            del _peers[key]


_release_cb = _Ref(_release)


@_Invoke
def _invoke(key, method, payload, write, writer):
    try:
        with _lock:
            callback = _peers[key].callback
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

    def open(self, domain: str, config: bytes | dict = b"", peer: Peer | None = None) -> Endpoint:
        """Open a domain on this thread. Use the resulting endpoint in a with block."""
        return Endpoint(self, domain, config, peer)

    def domains(self) -> list[str]:
        """Return the domains compiled into this SDK build."""
        with self.open("bridge") as endpoint:
            return json.loads(endpoint.call("domains"))


class Endpoint:
    def __init__(self, sdk: SDK, domain: str, config: bytes | dict, peer: Peer | None):
        self._lib = sdk._lib
        self._owner = threading.current_thread()
        self._handle = c.c_void_p()
        name = _Bytes.wrap(domain.encode())
        options = _Bytes.wrap(_encode(config) if isinstance(config, dict) else config)
        table = None
        if peer is not None:
            if not callable(peer):
                raise TypeError("peer must be callable")
            registration = _Registration(peer)
            key = id(registration)
            table = _Peer(1, c.sizeof(_Peer), key, _invoke, _retain, _release_cb)
            with _lock:
                _peers[key] = registration
        try:
            _run(
                self._lib.streaming_open_v1, name, options, table,
                c.byref(self._handle), reply_required=False,
            )
        finally:
            if table is not None:
                _release(key)
        if not self._handle:
            raise RuntimeError("SDK returned a null endpoint")

    def __reduce__(self):
        raise TypeError("endpoints cannot be copied or serialized")

    def _check(self):
        if threading.current_thread() is not self._owner:
            raise RuntimeError("use the endpoint on its opening thread")
        if not self._handle:
            raise RuntimeError("endpoint is closed")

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
            code = self._lib.streaming_close_v1(self._handle)
            if code in (Status.OK, Status.PANIC):
                self._handle = None
            if code:
                raise SDKError(code, "could not close endpoint")

    def __enter__(self):
        self._check()
        return self

    def __exit__(self, *_):
        self.close()
