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
                    return receiver, None
                return None, None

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

    def test_plasma_session_requires_local_active_greeter(self):
        good = ("User=44\nName=plasmalogin\nClass=greeter\nService=plasmalogin-greeter\n"
                "Type=wayland\nRemote=no\nActive=yes\nState=active\nSeat=seat0")
        for prop in good.splitlines():
            with patch.object(adapter, "output", side_effect=["g1", good.replace(prop, "")]):
                self.assertIsNone(adapter.plasma_session(44), prop)
        with patch.object(adapter, "output", side_effect=["g1", good]):
            self.assertEqual(adapter.plasma_session(44), "g1")

    def test_plasma_requests_are_connector_scoped(self):
        target = ["output.Virtual-2.enable", "output.Virtual-2.mode.3"]
        self.assertTrue(adapter.display_request(["--json"]))
        self.assertTrue(adapter.display_request(target + ["output.Virtual-2.position.3840,0",
                                                         "output.Virtual-2.priority.2"]))
        for extra in ("output.HDMI-A-1.disable", "output.Virtual-2.disable",
                      "output.Virtual-3.priority.1", "--help", "output.1.hdr.enable",
                      "output.Virtual-2.mode.1\n", None):
            self.assertFalse(adapter.display_request(target + [extra]))

    def test_plasma_broker_and_compositor_retirement(self):
        uid = os.getuid()
        # The fake greeter has the test runner's real kernel identity. No
        # Wayland compositor, system configuration or login session is used.
        with subprocess.Popen(["sleep", "15"]) as compositor:
            ready = threading.Event()
            address = "\0test.plasma." + str(os.getpid())
            def session(_):
                ready.set()
                return "g1"

            def command(args, **kwargs):
                self.assertEqual(args, ["/usr/bin/kscreen-doctor", "--json"])
                self.assertEqual(kwargs["env"]["WAYLAND_DISPLAY"], "wayland-11")
                return subprocess.CompletedProcess(args, 0, b'{"outputs":[]}', b"")

            with patch.object(adapter, "endpoint", return_value=address), \
                 patch.object(adapter, "output", return_value=str(compositor.pid)), \
                 patch.object(adapter, "plasma_display", return_value="wayland-11"), \
                 patch.object(adapter, "plasma_session", session), \
                 patch.object(adapter, "peer", return_value=uid + 1), \
                 patch.object(adapter.os, "getuid", return_value=uid + 2), \
                 patch.object(subprocess, "run", side_effect=command) as run:
                thread = threading.Thread(target=adapter.plasma, args=(uid + 1,))
                thread.start()
                try:
                    self.assertTrue(ready.wait(2))
                    for _ in range(50):
                        watch, generation = adapter.connect(uid + 1)
                        if watch:
                            break
                        time.sleep(.02)
                    self.assertIsNotNone(watch)
                    with watch:
                        self.assertRegex(generation, "^[0-9a-f]{32}$")
                        for query, result in [(b'["output.1.disable"]', b''),
                                              (b'["--json"]', b'OK\n{"outputs":[]}')]:
                            with socket.socket(socket.AF_UNIX) as channel:
                                channel.settimeout(2)
                                channel.connect(address + "." + generation)
                                channel.sendall(query + b"\n")
                                self.assertEqual(channel.makefile("rb").read(), result)
                        self.assertEqual(run.call_count, 1)
                        compositor.terminate()
                        self.assertEqual(watch.recv(1), b"")
                finally:
                    if compositor.poll() is None:
                        compositor.kill()
                    thread.join(2)
                self.assertFalse(thread.is_alive())

    def test_handoff_reuses_one_child_and_pins_the_published_inode(self):
        from types import SimpleNamespace
        from io import BytesIO
        child = SimpleNamespace(stdin=BytesIO(), poll=lambda: None)
        grant = ("3", "a" * 32, 106)
        replaced = ("3", "a" * 32, 107)
        with patch.object(adapter, "owner_session", side_effect=[None, grant, grant, replaced]), \
             patch.object(adapter.time, "sleep"), patch.object(subprocess, "Popen") as launch:
            adapter.transfer(child)
            launch.assert_not_called()
            self.assertEqual(child.stdin.getvalue(), b"PD" + b"a" * 32)

    def test_handoff_times_out_without_a_desktop_grant(self):
        from types import SimpleNamespace
        from io import BytesIO
        child = SimpleNamespace(stdin=BytesIO(), poll=lambda: None)
        with patch.object(adapter, "owner_session", return_value=None), \
             patch.object(adapter.time, "monotonic", side_effect=[1, 37]):
            adapter.transfer(child)
            self.assertEqual(child.stdin.getvalue(), b"P")

    def test_only_active_local_owner_and_live_published_socket_can_continue(self):
        good = (f"User={os.getuid()}\nClass=user\nService=plasmalogin\nType=wayland\n"
                "Remote=no\nActive=yes\nState=active\nSeat=seat0\nLockedHint=no")
        with tempfile.TemporaryDirectory() as runtime, patch.dict(os.environ, XDG_RUNTIME_DIR=runtime):
            publication = Path(runtime, "vibeshine2-display")
            publication.mkdir()
            generation = "2" * 32
            (publication / "current").symlink_to(generation)
            def observe(props):
                with patch.object(adapter, "output", side_effect=["4", props]):
                    return adapter.owner_session()
            self.assertIsNone(observe(good))
            with socket.socket(socket.AF_UNIX) as listener:
                listener.bind(str(publication / generation))
                self.assertEqual(observe(good)[:2], ("4", generation))
                for key in good.splitlines():
                    self.assertIsNone(observe(good.replace(key, "")), key)

    def test_wrong_session_and_non_greeter_are_refused(self):
        with patch.dict(os.environ, {"XDG_SESSION_ID": "12", "DISPLAY": ":0"}):
            for kind in ("user", "greeter"):
                text = f"Class={kind}\nUser={os.getuid()}\nSeat=seat0\nActive=yes\nType=x11"
                with patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], 0, text)):
                    self.assertEqual(adapter.active(), kind == "greeter")


if __name__ == "__main__":
    unittest.main()
