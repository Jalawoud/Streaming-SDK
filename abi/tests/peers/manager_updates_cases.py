"""Additional Linux host operations with temporary stores and private providers."""
import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch


def steam(Scenario, root):
    # XDG and the conventional location name the same library.
    data = root / ".local/share"
    install = data / "Steam"
    (install / "steamapps").mkdir(parents=True)
    with patch.dict(os.environ, HOME=str(root), XDG_DATA_HOME=str(data)):
        os.environ.pop("STREAMING_MACHINE_HOST", None)
        s = Scenario("libraries", {"steam": "default"})
        s.call("steam.default_roots", result=[str(install)])
        s.run(subset=True)
        os.environ["STREAMING_MACHINE_HOST"] = "1"
        s = Scenario("libraries", {"steam": "default"})
        s.call("steam.default_roots", result=[])
        s.run(subset=True)


def manager(Scenario, root):
    # Public fixture key and signed, metadata-only release. The local job
    # checks for updates. It cannot download or launch a package.
    config = root / "source.json"
    repository = root / "repo"
    candidate = repository / "fixture.host/linux-x86_64"
    candidate.mkdir(parents=True)
    (root / "publisher.pem").write_text(
        "-----BEGIN PUBLIC KEY-----\n"
        "MCowBQYDK2VwAyEAlib6f6f1RwD0axAcjuJOFMz9Wyo+2btM5OuZwGK4Wfc=\n"
        "-----END PUBLIC KEY-----\n")
    (candidate / "latest.json").write_text(json.dumps(dict(
        version="2.0.0", sha256="ae02fbb1537b3c0bc7d05e87ffb90549dd5f5ae91f05a27fb07a67fa0136dd9e",
        proof="8459a112af9163529675f8a45b650efe0eb1d4da50255069f867642f403c6bf1"
              "affd2fd45539d00d00b6b9aa1812d671ff52fa0e034be1249e85c15fb54a030d")))
    config.write_text(json.dumps(dict(pinned_key="publisher.pem", updates=dict(
        version="1.0.0", directory="bundles", repository=str(repository)))))
    inventory = dict(bundles={"fixture.host": str(config)})
    s = Scenario("managers", dict(kind="host", database=str(root / "plugins.db"), inventory=inventory))

    def queued(data):
        status = json.loads(data)
        item, = status["packages"]
        return (status["busy"] == "check" and status["processing"] == item["id"] == "fixture.host"
                and item["managed"] is True and item["installed"] == "1.0.0"
                and status["progress"] == dict(phase="check", position=1, total=1))

    s.call("updates.request", dict(action="check", id="fixture.host"), queued)
    s.call("operation.register", dict(id="sample", title="Sample", plugins=[], framed=True), None)
    s.call("operation.open", dict(id="sample", session=None), None)
    s.peer("operation.sample.owner", b"", b"\1result\0")
    s.call("operation.call_item", "frame", b"\1result\0")
    s.call("operation.last", result=dict(decision=dict(disposition="Fulfilled"), delivered=True))
    s.call("operation.close", result=None)
    s.run(subset=True, resources=True)


def preflight(Scenario, root):
    package = str(Path("frames-package").resolve(strict=True))
    app = dict(id="org.example.viewer", version="1.0.0", bundled_plugins=package)
    s = Scenario("managers", dict(app, kind="client", private_data=str(root)))
    args = ["plugins", "check-media"]
    s.peer("managers.authorize_preflight", dict(app, args=args), True)
    s.call("run_preflight", args, True)

    def strip_cli(output):
        # The SDK and each consumer flush separately. Preserve and verify
        # the entire consumer transcript on either side of the three CLI lines.
        report = (b"core.video-decode.test\tvideo-decode/1\tABI 1\n"
                  b"core.desktop-input.test\tdesktop-input/1\tABI 1\n"
                  b"checked 2 package media providers\n")
        assert output.count(report) == 1
        return output.replace(report, b"")

    s.run(subset=True, stdout=strip_cli)


def run(Scenario):
    with TemporaryDirectory() as directory, patch.dict(os.environ):
        root = Path(directory).resolve()
        os.environ.pop("STREAMING_MODULES", None)
        os.environ.pop("STREAMING_MODULAR_CLIENT", None)
        steam(Scenario, root)
        manager(Scenario, root)
        preflight(Scenario, root)
