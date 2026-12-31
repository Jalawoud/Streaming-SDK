"""Exercise supervisor transitions and loss of a display manager without a login."""
import importlib.util
from pathlib import Path
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest.mock import patch

script = Path(__file__).resolve().parents[1] / "service/linux/greeter.py"
spec = importlib.util.spec_from_file_location("adapter", script)
adapter = importlib.util.module_from_spec(spec)
spec.loader.exec_module(adapter)


class Greeter(unittest.TestCase):
    def test_login_and_logout(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            events = root / "events"
            stub = root / "host"
            stub.write_text("""
import sys, time
with open(sys.argv[1], "a") as out:
    print(" ".join(sys.argv[2:]), file=out, flush=True)
time.sleep(10)
""")
            display = root / "vibeshine2-display/current"
            display.parent.mkdir()
            receiver, sender = socket.socketpair()
            published = threading.Event()

            def connect(_):
                if published.is_set():
                    published.clear()
                    return receiver
                return None

            def wait(count):
                until = time.monotonic() + 4
                while time.monotonic() < until:
                    if events.exists() and len(events.read_text().splitlines()) == count:
                        return events.read_text().splitlines()[-1]
                    time.sleep(.03)
                self.fail("missing supervisor transition")

            stop = threading.Event()

            def tick(_):
                if stop.wait(.04):
                    raise SystemExit

            def serve():
                with patch.object(adapter, "connect", connect), patch.object(adapter, "time") as clock:
                    clock.sleep = tick
                    try:
                        adapter.supervise(2, "ab"*32, [sys.executable, stub, events])
                    except SystemExit:
                        pass

            with patch.dict(os.environ, XDG_RUNTIME_DIR=directory):
                thread = threading.Thread(target=serve)
                thread.start()
                try:
                    self.assertIn("--discovery-only", wait(1))
                    published.set()
                    self.assertIn("--desktop-source greeter:2", wait(2))
                    display.touch()
                    sender.close()
                    self.assertEqual("--supervised --init-port 48989 --lan", wait(3))
                    display.unlink()
                    self.assertIn("--discovery-only", wait(4))
                finally:
                    stop.set()
                    thread.join(5)
                    sender.close()
                    receiver.close()
                self.assertFalse(thread.is_alive())

    def test_wrong_session_and_non_greeter_are_refused(self):
        with patch.dict(os.environ, {"XDG_SESSION_ID": "12", "DISPLAY": ":0"}):
            for kind in ("user", "greeter"):
                text = f"Class={kind}\nUser={os.getuid()}\nSeat=seat0\nActive=yes\nType=x11"
                with patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], 0, text)):
                    self.assertEqual(adapter.active(), kind == "greeter")


if __name__ == "__main__":
    unittest.main()
