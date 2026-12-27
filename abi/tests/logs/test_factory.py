"""Exercise one C log factory across three bindings in the same process."""

from concurrent.futures import ThreadPoolExecutor
import ctypes
import json
import os
from threading import Barrier, get_ident
import unittest

from streaming_sdk import SDK, Status


class CrossLanguageLogs(unittest.TestCase):
    def test_concurrent_workers_and_registration_lifetime(self):
        sdk = SDK(os.environ["STREAMING_ABI_LIBRARY"])
        rust = ctypes.CDLL("./rust/debug/librust_log_worker.so").log_from_rust
        cpp = ctypes.CDLL("./cpp.so").log_from_cpp
        workers = [rust, cpp]
        for worker in workers:
            worker.argtypes = []
            worker.restype = ctypes.c_int

        # Both native workers must enter the peer before either can return.
        ready = Barrier(2, timeout=10)
        events = []

        def invoke(worker):
            return get_ident(), worker()

        def receive(method, payload):
            self.assertEqual(method, "logs.record")
            events.append((get_ident(), json.loads(payload)))
            ready.wait()
            return b""

        with sdk.open("logs", {}, receive) as factory, ThreadPoolExecutor(2) as pool:
            factory.call("factory.peer")
            replies = list(pool.map(invoke, workers))
            self.assertEqual([status for _, status in replies], [Status.OK, Status.OK])
            self.assertEqual(len(events), 2)
            callers = {thread for thread, _ in replies}
            callers.add(get_ident())
            callbacks = {thread for thread, _ in events}
            self.assertEqual(len(callbacks), 2)
            self.assertTrue(callbacks.isdisjoint(callers))
            by_owner = {entry["owner"]: entry["diagnostic"] for _, entry in events}
            self.assertEqual(by_owner["cpp"]["audit_id"], 41)
            self.assertEqual(by_owner["cpp"]["operation"], "capture")
            self.assertEqual(by_owner["rust"]["operation"], "feature.warning")
            self.assertEqual(by_owner["rust"]["outcome"], "Using fallback")

        # A closed registration cannot receive new events on any thread.
        self.assertEqual([worker() for worker in workers], [Status.FAILED, Status.FAILED])
        self.assertEqual(len(events), 2)


if __name__ == "__main__":
    unittest.main()
