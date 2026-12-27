"""Acquire and release trusted host capabilities using only private fixtures."""
import os
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

from extension_cases import BEGIN, STREAM
from update_cases import SEAT, WEB


def run(Scenario):
    s = Scenario("admission")
    s.call("@share.network")
    s.call("@share.request")
    s.call("@share.admission_host")
    s.run(subset=True)

    s = Scenario("admission", dict(session=True, plugin="fixture.preview"))
    s.call("@share.session")
    s.call("@share.active_session")
    s.call("@share.exchange")
    s.run(subset=True)

    s = Scenario("broker")
    s.call("activate", result=None)
    s.call("@share.graph")
    s.run(subset=True)

    s = Scenario("console")
    s.peer("console.authorize",
           dict(method="@share.web", action="grant_updater", module=WEB), True)
    s.call("@share.web")
    # Refuse before invoking the machine-specific seat resolver.
    s.peer("console.authorize",
           dict(method="@share.seat", action="grant_updater", module=SEAT), False)
    s.error("@share.seat", code=2, diagnostic=b"host did not authorize package update")
    s.run(subset=True)

    s = Scenario("desktop")
    s.call("@share.desktop.slot")
    s.peer("desktop.service.invoke", b"ping", b"pong")
    s.call("service.invoke", b"ping", b"pong")
    s.call("@share.desktop.service")
    s.run(subset=True)

    s = Scenario("diagnostics")
    s.call("@share.activities")
    s.run(subset=True)

    s = Scenario("extensions", dict(monitor=True))
    s.call("@share.registry")
    s.call("begin", dict(stream=STREAM, remaining_ms=500), BEGIN)
    s.call("@share.bindings")
    s.run(subset=True)

    with TemporaryDirectory() as directory, patch.dict(os.environ):
        root = Path(directory).resolve()
        os.environ.pop("STREAMING_MODULES", None)
        os.environ.pop("STREAMING_MODULAR_CLIENT", None)
        s = Scenario("logs", dict(owner="fixture.capture", directory=str(root / "logs")))
        s.call("@share.logs")
        s.call("@share.logger")
        s.call("@share.forwarded_logger")
        s.run(subset=True)

        s = Scenario("managers", dict(kind="host", database=str(root / "plugins.db")))
        s.call("@share.database")
        s.call("@share.manager")
        s.call("@share.operations")
        s.run(subset=True)

        bundle = root / "viewer"
        bundle.mkdir()
        s = Scenario("managers", dict(kind="client", id="org.example.viewer", version="1.0.0",
                                      private_data=str(root), bundled_plugins=str(bundle)))
        s.call("@share.viewer")
        s.run(subset=True)

    # No local operator authority. Never connect to the machine's protected store.
    s = Scenario("packages")
    s.call("@share.database")
    s.error("@share.protected_core", code=3, diagnostic=b"unsupported operation")
    s.error("@share.protected_builtin", code=3, diagnostic=b"unsupported operation")
    s.run(subset=True)

    s = Scenario("network", peer=False)
    s.call("@share.network")
    s.run(subset=True)
