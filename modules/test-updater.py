"""Exercise the shared updater on Linux using one or more Tsuki or Amaterasu binaries."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from publish import publish

HERE = Path(__file__).resolve().parent


def fixture(tmp, host):
    artifact = tmp / "artifact"
    if host:
        dist = tmp / "web"
        dist.mkdir()
        (dist / "index.html").write_text('<script src="/app.js"></script>')
        (dist / "app.js").write_text("// signed console")
        subprocess.run([sys.executable, "-B", HERE / "web-console/pack.py", dist, artifact],
                       check=True)
    else:
        artifact.write_text('{"clipboard_max_bytes":1024}')
    return artifact


def test(tmp, exe):
    # The distribution bootstrap prepares its active libraries even for queries.
    # Always exercise it in a disposable installation.
    modular = (exe.parent / "components.json").is_file()
    if modular:
        shutil.copytree(exe.parent, tmp / "package")
        exe = tmp / "package" / exe.name
    binaries = [exe, exe.parent / "streaming-runtime"] if modular else [exe]

    def hashes():
        return [hashlib.sha256(path.read_bytes()).hexdigest() for path in binaries]

    before = hashes()
    config = tmp / "modules.json"
    config.write_text("{}")
    env = dict(os.environ, STREAMING_MODULES=str(config), HOME=str(tmp),
               XDG_CONFIG_HOME=str(tmp / "config"), XDG_DATA_HOME=str(tmp / "data"))
    for flag in ("STREAMING_MODULAR_HOST", "STREAMING_MODULAR_CLIENT"):
        env.pop(flag, None)

    def run(*args):
        result = subprocess.run([exe, "modules", *args], env=env, capture_output=True,
                                text=True, timeout=30)
        assert result.returncode == 0, (args, result.stdout, result.stderr)
        return result.stdout

    rows = [line.split("\t") for line in run("list").splitlines()]
    inventory = {name: (contract, target, base) for name, contract, target, base in rows}
    assert len(inventory) == len(rows), rows
    host = "host.management.console" in inventory
    good, bad = ("host.management.console", "host.input.pointer") if host else ("client.device.redirection", "client.video.hud")
    base = inventory[good][2]

    def updater(*args):
        report = json.loads(run("updater", *args))
        modules = {m["id"]: m for m in report["modules"]}
        assert len(modules) == len(report["modules"]) and modules.keys() == inventory.keys(), report
        return report, modules

    initial, entries = updater("status")
    assert initial["mode"] == "off" and not any(m["configured"] for m in entries.values()), initial

    key = tmp / "publisher.pem"
    subprocess.run(["openssl", "genpkey", "-algorithm", "Ed25519", "-out", key], check=True)
    der = subprocess.check_output(["openssl", "pkey", "-in", key, "-pubout", "-outform", "der"])
    pins = {name: dict(key=der[-32:].hex(), repository=str(tmp / name), native=True)
            for name in (good, bad, "unknown.module")}
    config.write_text(json.dumps(pins))
    artifact = fixture(tmp, host)

    def offer(name, version):
        publish(tmp / name, key, artifact, name, *inventory[name][:2], version)
        return tmp / name / hashlib.sha256(artifact.read_bytes()).hexdigest()

    offer(good, "7.0.1")
    offer(bad, "7.0.1")
    manifest = tmp / bad / "latest.json"
    signed = json.loads(manifest.read_text())
    signed["signature"] = "00" * 64
    manifest.write_text(json.dumps(signed))

    idle, entries = updater("tick")
    assert idle["last_check"] is None and idle["next_check"] is None, idle
    assert {name for name, m in entries.items() if m["configured"]} == {good, bad}, idle
    assert entries[good]["available"] is None and entries[bad]["error"] is None, idle

    # Every command starts a new process. The policy and last check must persist.
    updater("policy", "check")
    first, entries = updater("tick")
    assert first["mode"] == "check" and first["next_check"] - first["last_check"] == 21600, first
    assert entries[good]["available"] == "7.0.1" and entries[good]["selected"] == base, first
    assert entries[bad]["error"] and entries[bad]["selected"] == inventory[bad][2], first

    # A new release cannot trigger another automatic check within the interval.
    blob = offer(good, "7.0.2")
    early, entries = updater("tick")
    assert early["next_check"] == first["next_check"] and entries[good]["available"] == "7.0.1", early
    checked, entries = updater("check", good)
    assert entries[good]["available"] == "7.0.2" and entries[good]["selected"] == base, checked

    data = blob.read_bytes()
    blob.write_bytes(bytes([data[0] ^ 1]) + data[1:])
    damaged, entries = updater("update", good)
    assert entries[good]["error"] and entries[good]["selected"] == base, damaged
    blob.write_bytes(data)
    installed, entries = updater("update")
    assert entries[good]["selected"] == "7.0.2" and entries[good]["can_rollback"], installed
    assert entries[good]["error"] is None and entries[bad]["error"], installed
    assert run("status", good).split()[:2] == [good, "7.0.2"]

    offer(good, "7.0.3")
    updater("policy", "install")
    automatic, entries = updater("tick")
    assert automatic["mode"] == "install" and entries[good]["selected"] == "7.0.3", automatic
    assert entries[bad]["error"] and not entries[bad]["can_rollback"], automatic
    previous, entries = updater("rollback", good)
    assert entries[good]["selected"] == "7.0.2", previous
    replay, entries = updater("update", good)
    assert entries[good]["error"] and entries[good]["selected"] == "7.0.2", replay
    updater("policy", "off")
    updater("policy", "install")
    retry, entries = updater("tick")
    assert entries[good]["error"] and entries[good]["selected"] == "7.0.2", retry
    original, entries = updater("rollback", good)
    assert entries[good]["selected"] == base and not entries[good]["can_rollback"], original
    assert run("status", good).split()[:2] == [good, base]
    updater("policy", "off")
    offer(good, "7.0.4")
    stopped, entries = updater("tick")
    assert stopped["mode"] == "off" and stopped["next_check"] is None, stopped
    assert entries[good]["selected"] == base, stopped
    assert hashes() == before
    print(f"PASS {exe.name} signed manual and scheduled updates, failure isolation, rollback and replay")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, nargs="+", help="application CLI or modular launcher")
    for binary in parser.parse_args().binary:
        with tempfile.TemporaryDirectory() as scratch:
            test(Path(scratch), binary.resolve(strict=True))
