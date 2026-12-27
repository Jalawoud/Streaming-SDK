"""Exercise the peer harness without loading a native SDK or a worker."""

import os
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest

import interactive


def record(method, data=b""):
    return method.encode() + b" " + str(len(data)).encode() + b"\n" + data


READY = record("@ready")
PENDING = record("call", b"pending")
BUSY = record("!error", b"4")


class Protocol(unittest.TestCase):
    def run_case(self, responses, **options):
        script = SimpleNamespace(calls=["call"], call_events={1: 0}, failures=set(),
                                 inputs={}, retries={0: (4, b"pending")})
        vars(script).update(options)
        consumer = f"""import os
os.write(1, {READY!r})
for i, reply in {responses!r}:
    assert os.read(0, 1) == bytes([i])
    os.write(1, reply)
assert not os.read(0, 1)
"""
        result = interactive.run(script, [sys.executable, "-B", "-c", consumer],
                                 os.environ.copy(), None, (), bytes, True)
        result.check_returncode()
        return result.stdout

    def test_pending_then_callback_on_either_side_of_response(self):
        success = record("call", b"ok")
        peer = record("q", b"hello")
        for order in [success + peer + READY, success + READY + peer, peer + success + READY]:
            with self.subTest(order=order):
                replies = [(0, PENDING + BUSY + READY), (0, order)]
                self.assertEqual(self.run_case(replies, call_events={2: 0}), peer + success)

    def test_reject_unexpected_status_payload_or_callbacks(self):
        for wrong in [record("call", b"bad") + BUSY, PENDING + record("!error", b"3"),
                      PENDING + record("!error", b"04"), PENDING + BUSY * 2,
                      PENDING * 2 + BUSY, PENDING + record("q", b"unexpected") + BUSY]:
            with self.subTest(wrong=wrong), self.assertRaises(AssertionError):
                self.run_case([(0, wrong + READY)])

    def test_receipt_is_binary_and_reused_verbatim(self):
        receipt = b"key\0\xff"
        first = record("first", receipt)
        second = record("second", b"ok")
        with TemporaryDirectory() as tmp:
            previous = Path.cwd()
            try:
                os.chdir(tmp)
                transcript = self.run_case([(0, first + READY), (1, second + READY)],
                                           calls=["first", "second"], retries={},
                                           call_events={1: 0, 2: 1},
                                           inputs={1: lambda replies: replies["first"]})
                self.assertEqual(transcript, first + second)
                self.assertEqual(Path("request1").read_bytes(), receipt)
            finally:
                os.chdir(previous)


if __name__ == "__main__":
    unittest.main()
