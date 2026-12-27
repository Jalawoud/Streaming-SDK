"""Linux processor negotiation and failed-surface retirement without a render node."""
import json
import os
import socket
from tempfile import TemporaryFile
from unittest.mock import patch

from publication_cases import _media


def run(Scenario):
    if os.environ.get("STREAMING_WORKER_SCENARIO") != "1":
        return

    # A worker without the launcher's approval stops before processor.start.
    with patch.dict(os.environ, VIBESHINE_STRUCTURED_WARNINGS="1"), TemporaryFile(dir=".") as log:
        os.environ.pop("VIBESHINE_EFFECTIVE_GRANTS", None)
        s = Scenario("capture")
        s.error("processor.serve", code=2, diagnostic=b"permission denied")
        s.run(subset=True, stderr=log)
        log.seek(0)
        assert json.load(log) == dict(warning="Frame processor stopped",
                                      reason="Worker exchange failed (permission denied)",
                                      outcome="No further frames will be published by this worker.",
                                      operation="frame.process", action="FailOperation", audit_id=None)

    # A user-level worker accepts the host-selected shape and retires on
    # EOF. Both ends are private sockets. No surface or device is supplied.
    shape = dict(width=16, height=16)
    hello = _media(dict(protocol="vibeshine.frame-processor/1", format=shape))
    grant = dict(level="user", revision=3, operations=[
        dict(interface="vibeshine.worker", major=1, operation="process")])
    host, worker = socket.socketpair()
    with host, worker, patch.dict(os.environ, VIBESHINE_EFFECTIVE_GRANTS=json.dumps(grant)):
        host.settimeout(2)
        host.sendall(hello)
        host.shutdown(socket.SHUT_WR)
        s = Scenario("capture")
        s.peer("processor.start", shape)
        s.peer("processor.cleanup")
        s.call("processor.serve")
        s.run(subset=True, stdin=worker)
        worker.close()
        with host.makefile("rb") as wire:
            assert wire.read(len(hello) + 1) == hello

    # Exchange the negotiated shape. Ordinary files must be rejected before
    # either surface is sent, even if their dimensions and lengths fit.
    host, worker = socket.socketpair()
    with host, worker, TemporaryFile(dir=".") as source, TemporaryFile(dir=".") as target:
        source.truncate(1024)
        target.truncate(1024)
        worker.settimeout(2)
        worker.sendall(hello)
        request = dict(input=dict(fd=source.fileno(), fence=source.fileno()),
                       output=dict(fd=target.fileno(), fence=target.fileno()),
                       sequence=23, timestamp_ns=200, timeout_ms=5000)
        s = Scenario("capture")
        s.call("processor.open", dict(socket=host.fileno(), format=shape, timeout_ms=5000))
        s.error("processor.process", request, code=2, diagnostic=b"invalid data")
        s.error("processor.process", request, code=2, diagnostic=b"broken pipe")
        s.call("cleanup")
        s.error("processor.process", request, diagnostic=b"processor is not open")
        s.run(subset=True, pass_fds=(host.fileno(), source.fileno(), target.fileno()))
        host.close()
        with worker.makefile("rb") as wire:
            assert wire.read(len(hello) + 1) == hello
