"""Exercise a second, peerless cancellation handle in each application's process."""
import os
from pathlib import Path
from tempfile import TemporaryDirectory, TemporaryFile
from unittest.mock import patch

from application_cases import _controller, _ok


def application(Scenario, signal):
    s = Scenario("application")
    app = dict(app_id=7)
    s.call("prepare_launch", app, _controller)
    s.call("is_cancelled", {}, False)
    s.call(signal, {}, True)
    s.call("is_cancelled", {}, True)
    s.error("launch", app, 2, b"application launch cancelled before provider entry")

    # A retired controller must leave the next attempt alone.
    s.call("prepare_launch", app, _controller)
    s.peer("application.launch", dict(app_id=7, cancelled=False), _ok(None))
    s.call("launch", app, _ok(None))
    s.call("is_cancelled", {}, False)
    s.call(signal, {}, True)
    s.call("is_cancelled", {}, True)
    s.peer("application.cleanup", None, None)
    s.call("cleanup", {}, None)
    s.error("is_cancelled", {}, diagnostic=b"no launch attempt")
    s.run(subset=True, control=signal)


def client(Scenario, root):
    data, bundled = root / "data", root / "providers"
    data.mkdir()
    bundled.mkdir()
    s = Scenario("client", {"deferred": True})
    s.error("stop", diagnostic=b"no client")
    s.call("initialize", dict(name="Cancellation", id="org.example.cancel",
                              private_data=str(data), bundled_plugins=str(bundled)), None)
    for install in (False, True):
        if install:
            # This child process owns the CLI signal handler. No signals are sent.
            s.call("interrupt_flag", result=None)
            s.error("interrupt_flag", code=2, diagnostic=lambda msg: b"already registered" in msg)
        s.call("stopped", result=False)
        s.call("stop", result=None)
        s.call("stopped", result=True)
        s.call("fixture_options", {"mode": "1280x720x60", "decoder": "software"}, None)
        s.error("play_fixture_bytes", b"", 2, lambda msg: b"cancelled" in msg)
        s.call("reset_stop", result=None)
        s.call("stopped", result=False)

    # The consumer's argv is not a client command. Dispatch must return the CLI
    # failure status and consume the client without executing any command.
    s.call("main", result=False)
    s.error("version", diagnostic=b"client already consumed")
    with TemporaryFile(dir=root) as log:
        s.run(subset=True, control="stop", stderr=log)
        log.seek(0)
        assert b"org.example.cancel: Usage: " in log.read()


def run(Scenario):
    for signal in ("cancel_session", "stop"):
        application(Scenario, signal)
    with TemporaryDirectory(dir=Path.cwd()) as root, patch.dict(os.environ):
        for key in ("STREAMING_MODULES", "STREAMING_MODULAR_CLIENT"):
            os.environ.pop(key, None)
        client(Scenario, Path(root))
