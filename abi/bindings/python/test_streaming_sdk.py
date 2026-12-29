"""Conformance checks against a real shared library selected by the runner."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from copy import copy
import ctypes as c
import gc
import json
import os
from pathlib import Path
import subprocess
import sys
import threading
import unittest
import weakref
from unittest.mock import patch

import streaming_catalog as catalog
from streaming_sdk import Present, SDK, SDKError, Status


class SpanTests(unittest.TestCase):
    def test_copy_beyond_string_at_limit(self):
        from streaming_sdk import _Bytes

        # Exercise the large-span path without allocating multiple GiB.
        data = b"a\x00b\xff"
        span = _Bytes.wrap(data)
        with patch("streaming_sdk._STRING_AT_MAX", 3), patch.object(c, "string_at") as narrow:
            self.assertEqual(span.copy(), data)
            narrow.assert_not_called()


class SDKTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.sdk = SDK(os.environ["STREAMING_ABI_LIBRARY"])

    def require_domain(self, name):
        if name not in self.sdk.domains():
            self.skipTest(f"{name} domain not linked")


class ShutdownTests(unittest.TestCase):
    def test_worker_owned_handle_during_interpreter_shutdown(self):
        result = subprocess.run(
            [sys.executable, "-B", "-X", "faulthandler", Path(__file__).with_name("shutdown_probe.py")],
            capture_output=True, timeout=15, text=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("worker closed safely after retirement", result.stdout, result.stderr)


class BridgeTests(SDKTests):
    def test_binary_and_errors(self):
        self.assertIn("bridge", self.sdk.domains())
        with self.sdk.open(catalog.DOMAIN_BRIDGE) as endpoint:
            with self.assertRaises(SDKError) as error:
                endpoint.call("missing")
            self.assertEqual(error.exception.code, Status.UNSUPPORTED)
            self.assertTrue(str(error.exception))
            for payload in (b"", b"\x00\xff\x00", bytes(range(256)) * 1024):
                self.assertEqual(endpoint.call("echo", payload), payload)
            with self.assertRaises(TypeError):
                copy(endpoint)
        endpoint.close()
        with self.assertRaisesRegex(RuntimeError, "closed"):
            endpoint.call("echo")

    def test_registered_peer_lifetime(self):
        def callback(method, data):
            return method.encode() + b"\x00" + data[::-1]

        released = []
        reference = weakref.ref(callback)
        with self.sdk.open("bridge", peer=callback,
                           on_peer_release=lambda: released.append(reference() is not None)) as endpoint:
            del callback
            gc.collect()
            self.assertIsNotNone(reference())
            self.assertEqual(endpoint.call("invoke", b"\xff\x00"), b"invoke\x00\x00\xff")
            self.assertEqual(released, [])
        gc.collect()
        self.assertIsNone(reference())
        self.assertEqual(released, [True])

    def test_open_failure_releases_registration(self):
        def callback(name, data):
            return data

        released = []

        def release():
            released.append("retained")
            raise RuntimeError("cleanup must not replace the open error")

        reference = weakref.ref(callback)
        with self.assertRaises(ValueError):
            self.sdk.open("bridge", on_peer_release=release)
        with self.assertRaises(TypeError):
            self.sdk.open("bridge", peer=callback, on_peer_release=1)
        with self.sdk.open("bridge") as source, source.share("store") as store:
            # A duplicate service fails validation before C retains the peer.
            with self.assertRaises(SDKError):
                self.sdk.open("bridge", peer=callback, services=[store, store], on_peer_release=release)
            self.assertEqual(released, [])
        # A missing domain fails after retention and still owes a release.
        with patch.object(sys, "unraisablehook") as unraisable:
            with self.assertRaises(SDKError) as failure:
                self.sdk.open("missing", peer=callback, on_peer_release=release)
            self.assertEqual(failure.exception.code, Status.UNSUPPORTED)
            unraisable.assert_not_called()
        self.assertEqual(released, ["retained"])
        del callback
        gc.collect()
        self.assertIsNone(reference())

    def test_peer_error_and_recovery(self):
        def callback(method, data):
            if data == b"diagnosis":
                raise SDKError(Status.INVALID, "bad input ✓")
            if data == b"unexpected":
                raise ValueError("private detail")
            if data == b"reenter":
                endpoint.close()
            return data

        with self.sdk.open("bridge", peer=callback) as endpoint:
            for payload, status in (
                (b"diagnosis", Status.INVALID),
                (b"unexpected", Status.FAILED),
                (b"reenter", Status.BUSY),
            ):
                with self.assertRaises(SDKError) as error:
                    endpoint.call("invoke", payload)
                self.assertEqual(error.exception.code, status)
                self.assertNotIn("private detail", str(error.exception))
                if payload == b"diagnosis":
                    self.assertEqual(str(error.exception), "bad input ✓")
                self.assertEqual(endpoint.call("invoke", b"ok"), b"ok")

    def test_thread_affinity(self):
        with self.sdk.open("bridge") as endpoint, ThreadPoolExecutor(1) as pool:
            for operation in (lambda: endpoint.call("echo"), endpoint.close):
                with self.assertRaisesRegex(RuntimeError, "opening thread"):
                    pool.submit(operation).result()
            self.assertEqual(endpoint.call("echo", b"x"), b"x")

    def test_independent_peers(self):
        def run(index):
            token = bytes([index])
            with self.sdk.open("bridge", peer=lambda _, data: token + data) as endpoint:
                self.assertEqual(endpoint.call("invoke", b"\x00"), token + b"\x00")

        with ThreadPoolExecutor(4) as pool:
            list(pool.map(run, range(32)))


class ResourceTests(SDKTests):
    def test_binding_lifetime(self):
        with self.sdk.open("bridge") as endpoint:
            endpoint.bind_bytes("blob", b"\xff\x00x")
            self.assertEqual(endpoint.call("resource", b"blob"), b"3")
            buffer = c.create_string_buffer(17)
            address = c.c_void_p(c.addressof(buffer))
            with self.assertRaises(SDKError) as error:
                endpoint.bind_native_trusted("blob", "bad kind", address, 17, owner=buffer)
            self.assertEqual(error.exception.code, Status.INVALID)
            self.assertEqual(endpoint.call("resource", b"blob"), b"3")
            with self.assertRaises(TypeError):
                endpoint.bind_native_trusted("blob", "bytes", address.value, 17, owner=buffer)
            with self.assertRaises(ValueError):
                endpoint.bind_native_trusted("blob", "bytes", address, -1, owner=buffer)
            endpoint.bind_native_trusted("blob", "bytes", address, 17, owner=buffer)
            ref = weakref.ref(buffer)
            del buffer
            gc.collect()
            self.assertIsNotNone(ref())
            self.assertEqual(endpoint.call("resource", b"blob"), b"17")
            endpoint.unbind("blob")
            gc.collect()
            self.assertIsNone(ref())
            with self.assertRaises(SDKError):
                endpoint.call("resource", b"blob")
            endpoint.bind_bytes("blob", b"")
            self.assertEqual(endpoint.call("resource", b"blob"), b"0")

    def test_provider_owns_opaque_resource_after_unbind(self):
        self.require_domain("diagnostics")
        releases = []
        with self.sdk.open("diagnostics") as endpoint:
            owner = c.create_string_buffer(1)
            ref = weakref.ref(owner)
            endpoint.bind_native_trusted(
                "backend", "provider.owner", c.c_void_p(c.addressof(owner)), 0, owner=owner,
                on_release=lambda: releases.append(ref() is not None),
            )
            del owner
            endpoint.call_json("lifecycle.pin_owner", "backend")
            endpoint.unbind("backend")
            gc.collect()
            self.assertIsNotNone(ref())
            self.assertEqual(releases, [])
            endpoint.call_json("lifecycle.drop_owner", "backend")
            gc.collect()
            self.assertIsNone(ref())
        self.assertEqual(releases, [True])

    def test_native_release_only_after_retention(self):
        releases = []
        owner = c.create_string_buffer(1)
        address = c.c_void_p(c.addressof(owner))

        def release():
            releases.append("first")
            raise KeyboardInterrupt("must not cross a C release callback")

        with patch.object(sys, "unraisablehook") as unraisable:
            with self.sdk.open("bridge") as endpoint:
                endpoint.bind_native_trusted("blob", "bytes", address, 1, owner=owner, on_release=release)
                with self.assertRaises(TypeError):
                    endpoint.bind_native_trusted("blob", "bytes", address, 1, owner=owner, on_release=1)
                with self.assertRaises(SDKError):
                    endpoint.bind_native_trusted(
                        "blob", "bad kind", address, 1, owner=owner,
                        on_release=lambda: releases.append("rejected"),
                    )
                self.assertEqual(releases, [])
                endpoint.bind_native_trusted(
                    "blob", "bytes", address, 1, owner=owner,
                    on_release=lambda: releases.append("second"),
                )
                self.assertEqual(releases, ["first"])
                self.assertEqual(endpoint.call("resource", b"blob"), b"1")
            endpoint.close()
            self.assertEqual(releases, ["first", "second"])
            unraisable.assert_not_called()

    def test_worker_releases_pin_after_close(self):
        self.require_domain("desktop")
        finish = threading.Event()
        released = threading.Event()
        threads = []

        def peer(method, payload):
            if method == "desktop.capture.cleanup":
                finish.wait(5)
            return b""

        def release():
            threads.append(threading.get_ident())
            released.set()

        # The worker retains the opaque sentinel. No frame or GPU call uses it.
        owner = c.create_string_buffer(1)
        try:
            with self.sdk.open("desktop", {"cleanup": True}, peer) as endpoint:
                endpoint.bind_native_trusted(
                    "surface", "d3d11.texture", c.c_void_p(c.addressof(owner)), 0,
                    owner=owner, on_release=release,
                )
                endpoint.call_json("capture.start", {"resources": {"surface": "d3d11.texture"}})
                endpoint.unbind("surface")
                endpoint.call("capture.retire_async")
            self.assertFalse(released.is_set())
        finally:
            finish.set()
        self.assertTrue(released.wait(5))
        self.assertEqual(len(threads), 1)
        self.assertNotEqual(threads[0], threading.get_ident())

    def test_borrowed_view_and_service(self):
        def peer(method, data):
            self.assertEqual(self.sdk.view_bytes("payload"), data)

            def consume(address, length):
                self.assertEqual(c.string_at(address, length), data)

            self.sdk.with_native_view_trusted("payload", "bytes", consume)
            with self.assertRaises(SDKError):
                self.sdk.with_native_view_trusted("payload", "unknown", consume)
            with self.assertRaises(SDKError):
                self.sdk.service("unknown", data)
            if method == "borrow":
                with self.assertRaises(SDKError):
                    self.sdk.service("echo", data)
            if data == b"fail":
                raise SDKError(Status.INVALID, "bad frame")
            if method == "scoped":
                return self.sdk.service("echo", data[::-1])
            return data

        payload = b"\x00\xff\x01"
        with self.sdk.open("bridge", peer=peer) as endpoint:
            for method in ("borrow", "scoped"):
                with self.assertRaisesRegex(SDKError, "bad frame"):
                    endpoint.call(method, b"fail")
                expected = payload if method == "borrow" else payload[::-1]
                self.assertEqual(endpoint.call(method, payload), expected)
                with self.assertRaises(SDKError):
                    self.sdk.view_bytes("payload")
                with self.assertRaises(SDKError):
                    self.sdk.service("echo", payload)


class SharedTests(SDKTests):
    def test_reentrant_retirement_during_peer_release(self):
        if self.sdk._runtime is None:
            self.skipTest("legacy library without runtime retirement")

        releases = []
        with self.sdk.open("bridge") as root, root.share("runtime") as grant, \
                root.share("runtime_control") as authority:
            def retire():
                with self.sdk.open("bridge", services=[authority]) as control:
                    control.call("runtime.retire")
                return threading.get_ident()

            def release():
                try:
                    retire()
                except SDKError as error:
                    releases.append((threading.get_ident(), error.code))

            def open_peer(domain):
                return self.sdk.open(domain, peer=lambda _, data: data, services=[grant],
                                     on_peer_release=release)

            # Even cleanup before open returns must run under C's retirement guard.
            with self.assertRaises(SDKError) as failure:
                open_peer("missing")
            self.assertEqual(failure.exception.code, Status.UNSUPPORTED)
            self.assertEqual(releases, [(threading.get_ident(), Status.BUSY)])
            with open_peer("bridge") as child, ThreadPoolExecutor(1) as pool:
                worker = pool.submit(retire).result(timeout=5)
                self.assertNotEqual(worker, threading.get_ident())
                self.assertEqual(releases[-1], (worker, Status.BUSY))
                with self.assertRaises(SDKError):
                    child.call("invoke", b"retired")
            retire()
            self.assertEqual(len(releases), 2)

    def test_retirement_drains_peer_after_resource_release(self):
        if self.sdk._runtime is None:
            self.skipTest("legacy library without runtime retirement")

        def callback(method, data):
            return data

        owner = weakref.ref(callback)
        with self.sdk.open("bridge") as root, root.share("runtime") as grant:
            results = []

            def release():
                try:
                    root.call("runtime.retire")
                except SDKError as error:
                    results.append(error.code)

            storage = c.create_string_buffer(b"held")
            address = c.c_void_p(c.addressof(storage))
            with self.sdk.open("bridge", services=[grant], peer=callback) as endpoint:
                del callback
                endpoint.bind_native_trusted(
                    "blob", "bytes", address, 4, owner=storage, on_release=release,
                )
                with self.assertRaises(SDKError) as busy:
                    root.call("runtime.retire")
                self.assertEqual(busy.exception.code, Status.BUSY)
                self.assertEqual(endpoint.call("invoke", b"works"), b"works")
                endpoint.unbind("blob")
                self.assertEqual(results, [Status.BUSY])
                self.assertIsNotNone(owner())
                self.assertEqual(root.call("runtime.retire"), b"")
                gc.collect()
                self.assertIsNone(owner())
                with self.assertRaises(SDKError):
                    endpoint.bind_native_trusted(
                        "blob", "bytes", address, 4, owner=storage,
                        on_release=lambda: results.append("rejected"),
                    )
                self.assertEqual(results, [Status.BUSY])
                with self.assertRaises(SDKError):
                    endpoint.call("invoke", b"expired")

    def test_full_service_array_keeps_both_runtime_gates(self):
        with ExitStack() as stack:
            roots = [stack.enter_context(self.sdk.open("bridge")) for _ in range(65)]
            grants = [stack.enter_context(root.share("runtime")) for root in roots]
            store = stack.enter_context(roots[0].share("store"))
            roots[0].call("set", b"at capacity")
            with self.assertRaises(ValueError):
                self.sdk.open("bridge", services=[store, *grants])
            with self.sdk.open("bridge", services=[store, *grants[:64]],
                               peer=lambda method, payload: payload) as child:
                self.assertEqual(child.call("get"), b"at capacity")
                self.assertEqual(child.call("invoke", b"alive"), b"alive")
                roots[63].call("runtime.retire")
                with self.assertRaises(SDKError):
                    child.call("invoke", b"expired")

    def test_close_while_opening(self):
        with self.sdk.open("bridge") as source:
            source.call("set", b"kept")
            store = source.share("store")

        with store, ThreadPoolExecutor(1) as pool:
            def services():
                yield store
                # The open has already borrowed store. Its caller can now
                # release it without invalidating that pending open.
                pool.submit(store.close).result()

            with self.sdk.open("bridge", services=services()) as other:
                self.assertEqual(other.call("get"), b"kept")

    def test_service_lifetime(self):
        with self.sdk.open("bridge") as source:
            with self.assertRaises(SDKError) as error:
                source.share("unknown")
            self.assertEqual(error.exception.code, Status.UNSUPPORTED)
            source.call("set", b"\xff\x00")
            store = source.share("store")
            with self.assertRaises(TypeError):
                copy(store)
            with self.assertRaises(SDKError):
                self.sdk.open("bridge", services=[store, store])
            with self.assertRaises(TypeError):
                self.sdk.open("bridge", services=[123])
            with self.sdk.open("bridge", services=[store]) as other:
                self.assertEqual(other.call("get"), b"\xff\x00")
                other.call("set", b"updated")
                self.assertEqual(source.call("get"), b"updated")
            with self.sdk.open("bridge") as independent:
                self.assertEqual(independent.call("get"), b"")

        def open_on_worker():
            with self.sdk.open("bridge", services=[store]) as other:
                store.close()
                self.assertEqual(other.call("get"), b"updated")
                other.call("set", b"again")
                return other.call("get")

        with store, ThreadPoolExecutor(1) as pool:
            self.assertEqual(pool.submit(open_on_worker).result(), b"again")
        with self.assertRaisesRegex(RuntimeError, "closed"):
            self.sdk.open("bridge", services=[store])


class CooperativeTests(SDKTests):
    def test_plugin_owned_track_edits(self):
        self.require_domain(catalog.DOMAIN_COOPERATIVE)

        def peer(method, data):
            request = json.loads(data)
            if method.startswith("cooperative.accept."):
                return bytes([len(request["candidate"]) <= 24])
            if method == "cooperative.call.speaker":
                return json.dumps("host " + request["value"]).encode()
            if method == "cooperative.call.upper":
                return json.dumps(request["value"].upper()).encode()
            raise ValueError(method)

        config = {"participants": [
            {"name": "upper"},
            {"name": "speaker", "priority": 1, "key": "main"},
        ]}
        with self.sdk.open(catalog.DOMAIN_COOPERATIVE, config, peer=peer) as point:
            def render(key, text):
                return point.call_json(catalog.METHOD_COOPERATIVE_TRANSFORM,
                                       {"key": key, "value": text})

            self.assertEqual(render("main", "hello"), "HOST HELLO")
            self.assertEqual(render("other", "hello"), "HELLO")
            self.assertEqual(render("main", "a" * 22), "A" * 22)
            point.call_json(catalog.METHOD_COOPERATIVE_REVOKE, "speaker")
            self.assertEqual(render("main", "hello"), "HELLO")


class PresentTests(SDKTests):
    def test_one_shot(self):
        calls = []
        saved = []

        def submit():
            calls.append("present")
            return Present.ACCEPTED

        def hook(proceed):
            saved.append(proceed)
            with ThreadPoolExecutor(1) as pool:
                self.assertEqual(pool.submit(proceed).result(), Present.INVALID)
            self.assertEqual(proceed(), Present.ACCEPTED)
            self.assertEqual(proceed(), Present.USED)
            return -77

        self.assertEqual(self.sdk.present(hook, submit), -77)
        self.assertEqual(saved[0](), Present.INVALID)
        self.assertEqual(self.sdk.present(lambda _: Present.SKIPPED, submit), Present.SKIPPED)
        self.assertEqual(calls, ["present"])
        self.assertEqual(self.sdk.present(lambda proceed: proceed(), lambda: -123), -123)
        self.assertEqual(self.sdk.present(lambda _: 2, submit), Present.INVALID)

    def test_exceptions(self):
        saved = []

        def fail(*args):
            saved.extend(args)
            raise ValueError("local error")

        with self.assertRaisesRegex(ValueError, "local error"):
            self.sdk.present(fail, lambda: Present.ACCEPTED)
        self.assertEqual(saved[0](), Present.INVALID)
        with self.assertRaisesRegex(ValueError, "local error"):
            self.sdk.present(lambda proceed: proceed(), fail)
        result = self.sdk.present(lambda proceed: proceed(), lambda: Present.ACCEPTED)
        self.assertEqual(result, Present.ACCEPTED)


class StateTests(SDKTests):
    def test_temporary_files(self):
        self.require_domain("state")
        with self.sdk.open("state", {}) as state:
            path = {"area": "temporary", "name": "x"}
            data = [0, 255, 42]
            self.assertIsNone(state.call_json("files.write", dict(path, data=data)))
            self.assertEqual(state.call_json("files.read", path), data)
            with self.assertRaises(SDKError):
                state.call_json("files.read", dict(path, name="../x"))


def payload(field: str) -> bytes:
    if field == "@empty":
        return b""
    if field.startswith("@hex:"):
        return bytes.fromhex(field[5:])
    return field.encode()


class VectorTests(SDKTests):
    @unittest.skipUnless("STREAMING_VECTORS" in os.environ, "no vector file configured")
    def test_shared_vectors(self):
        rows = 0
        with open(os.environ["STREAMING_VECTORS"], encoding="ascii") as vectors:
            for number, line in enumerate(vectors, 1):
                line = line.removesuffix("\n")
                if not line:
                    continue
                rows += 1
                with self.subTest(line=number):
                    fields = line.split("\t")
                    self.assertEqual(len(fields), 5)
                    self.assertTrue(all(fields), "empty field")
                    domain, config, method, data, expected = fields
                    with self.sdk.open(domain, config.encode()) as endpoint:
                        self.assertEqual(endpoint.call(method, payload(data)), payload(expected))
        self.assertGreater(rows, 0, "empty vector file")


if __name__ == "__main__":
    unittest.main()
