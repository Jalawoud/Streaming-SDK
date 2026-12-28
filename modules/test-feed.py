"""Test publisher provisioning. Optionally verify local releases with real application CLIs."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from feed import pins, public_key, repository
from publish import publish

HERE = Path(__file__).resolve().parent


def reject(fn, *args):
    try:
        fn(*args)
    except (ValueError, subprocess.CalledProcessError):
        return
    raise AssertionError(f"unexpected success for {fn.__name__}")


def check_layout(tmp, key):
    inventory = ("host.input.devices\tvk-hid-evdev/1\tany\t0.1.0\n"
                 "host.management.console\tweb-console/1\tany\t0.1.0\n"
                 "client.input.devices\tclient-input/1\tarm64\t0.1.0\n")
    repo = repository("https://updates.example.org/core/", tmp / "pins.json")
    assert not pins(inventory, ["host.input.devices"], repo, key, False)["host.input.devices"].get("native")
    for ids in (["host.management.console"], ["client.input.devices"], ["missing"], ["host.input.devices", "host.input.devices"]):
        reject(pins, inventory, ids, repo, key, False)
    for bad in ("../escape", "a//b", "/a", "a%2fb", "a?b"):
        reject(pins, inventory.replace("client-input/1", bad), ["client.input.devices"], repo, key, True)
    for bad in ("http://updates.test", "https://a@b", "https://b?q", "https://#a", "relative"):
        reject(repository, bad, tmp / "pins.json")
    reject(repository, str(tmp), tmp / "pins.json")
    native = "host.input.devices\tdistribution/2/abc\tx86_64-unknown-linux-gnu\t0.1.0"
    out = pins(native, ["host.input.devices"], repo, key, True)["host.input.devices"]
    assert out["native"] and out["repository"] == (
        "https://updates.example.org/core/host.input.devices/x86_64-unknown-linux-gnu/distribution/2/abc")
    assert pins(native.replace("abc", "def"), ["host.input.devices"], repo, key, True)["host.input.devices"] != out
    print("PASS public key, explicit grants, target and baseline-specific feed paths")


def exercise(app, tmp, private, public):
    if (app.parent / "components.json").is_file():
        shutil.copytree(app.parent, tmp / "package")
        app = tmp / "package" / app.name
    env = dict(os.environ, HOME=str(tmp), XDG_CONFIG_HOME=str(tmp / "config"),
               XDG_DATA_HOME=str(tmp / "data"))
    for name in ("STREAMING_MODULES", "STREAMING_MODULAR_HOST", "STREAMING_MODULAR_CLIENT"):
        env.pop(name, None)
    config = tmp / "modules.json"
    def run(*args):
        return subprocess.check_output([app, "modules", *args], env=env, text=True, timeout=60)
    rows = [line.split("\t") for line in run("list").splitlines()]
    inventory = {name: (contract, target) for name, contract, target, version in rows}
    module = "host.management.console" if "host.management.console" in inventory else "client.device.redirection"
    command = [sys.executable, "-B", HERE / "feed.py", app, public, tmp / "feeds", config, module]
    artifact = tmp / "artifact"
    if module == "host.management.console":
        command.append("--allow-code")
        dist = tmp / "dist"
        dist.mkdir()
        (dist / "index.html").write_text('<script src="/entry.js"></script>')
        (dist / "entry.js").write_text("// test")
        subprocess.run([sys.executable, "-B", HERE / "web-console/pack.py", dist, artifact], check=True)
    else:
        artifact.write_text('{"clipboard_max_bytes":2048}')
    subprocess.run(command, check=True, env=env, stdout=subprocess.PIPE)
    before = config.read_bytes()
    assert subprocess.run(command, env=env, capture_output=True).returncode != 0
    assert config.read_bytes() == before
    entries = json.loads(before)
    assert list(entries) == [module]
    publish(Path(entries[module]["repository"]), private, artifact, module, *inventory[module], "8.0.1")
    env["STREAMING_MODULES"] = str(config)
    assert run("check", module).split() == [module, "8.0.1", "available"]
    assert run("update", module).split()[:2] == [module, "8.0.1"]
    assert run("status", module).split() == [module, "8.0.1"]
    assert run("rollback", module).split()[1] != "8.0.1"
    print(f"PASS {app.name} {module} pin provisioning, no overwrite, signed update and rollback")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("apps", nargs="*", type=Path)
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        private, public = root / "test.pem", root / "test.pub.pem"
        subprocess.run(["openssl", "genpkey", "-algorithm", "Ed25519", "-out", private], check=True)
        subprocess.run(["openssl", "pkey", "-in", private, "-pubout", "-out", public], check=True)
        key = public_key(public)
        assert len(bytes.fromhex(key)) == 32
        wrong = root / "wrong.pem"
        subprocess.run(["openssl", "genpkey", "-algorithm", "X25519", "-out", private.with_suffix(".x")], check=True)
        subprocess.run(["openssl", "pkey", "-in", private.with_suffix(".x"), "-pubout", "-out", wrong], check=True)
        reject(public_key, wrong)
        check_layout(root, key)
        for i, cli in enumerate(parser.parse_args().apps):
            temp = root / str(i)
            temp.mkdir()
            exercise(cli.resolve(strict=True), temp, private, public)
