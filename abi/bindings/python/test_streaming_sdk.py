"""Conformance checks against a real shared library selected by the runner."""

from concurrent.futures import ThreadPoolExecutor
from copy import copy
import gc
import os
import unittest
import weakref

from streaming_sdk import SDK, SDKError, Status


class SDKTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.sdk = SDK(os.environ["STREAMING_ABI_LIBRARY"])


class BridgeTests(SDKTests):
    def test_binary_and_errors(self):
        self.assertIn("bridge", self.sdk.domains())
        with self.sdk.open("bridge") as endpoint:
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

        reference = weakref.ref(callback)
        with self.sdk.open("bridge", peer=callback) as endpoint:
            del callback
            gc.collect()
            self.assertIsNotNone(reference())
            self.assertEqual(endpoint.call("invoke", b"\xff\x00"), b"invoke\x00\x00\xff")
        gc.collect()
        self.assertIsNone(reference())

    def test_open_failure_releases_registration(self):
        def callback(name, data):
            return data

        reference = weakref.ref(callback)
        with self.assertRaises(SDKError):
            self.sdk.open("missing", peer=callback)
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


class StateTests(SDKTests):
    def test_temporary_files(self):
        with self.sdk.open("state", {}) as state:
            path = {"area": "temporary", "name": "x"}
            data = [0, 255, 42]
            self.assertIsNone(state.call_json("files.write", dict(path, data=data)))
            self.assertEqual(state.call_json("files.read", path), data)
            with self.assertRaises(SDKError):
                state.call_json("files.read", dict(path, name="../x"))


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
                        self.assertEqual(endpoint.call(method, data.encode()), expected.encode())
        self.assertGreater(rows, 0, "empty vector file")


if __name__ == "__main__":
    unittest.main()
