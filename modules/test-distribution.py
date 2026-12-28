"""Exercise every library using a disposable copy of a Linux package."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

from distribution import digest, release


def test(source, tmp, binary=None):
    package = tmp/"package"
    shutil.copytree(source, package)
    entries = json.loads((package/"components.json").read_text())
    host = any(e["id"] == "host.video.encoder" for e in entries)
    if host:
        exe = package/"vibeshine-core"
    else:
        clients = [p for p in package.iterdir()
                   if p.is_file() and os.access(p, os.X_OK) and p.name != "streaming-runtime"
                   and (not binary or p.name == binary)]
        if len(clients) != 1:
            raise ValueError("expected one packaged client launcher, select its filename with --bin")
        exe, = clients
    key = tmp/"test.pem"
    subprocess.run(["openssl", "genpkey", "-algorithm", "Ed25519", "-out", key], check=True)
    der = subprocess.check_output(["openssl", "pkey", "-in", key, "-pubout", "-outform", "der"])
    config = tmp/"modules.json"
    config.write_text(json.dumps({name: dict(key=der[-32:].hex(), repository=str(tmp/name), native=True)
                                  for name in (e["id"] for e in entries)}))
    env = dict(os.environ, STREAMING_MODULES=str(config), HOME=str(tmp))

    def run(*args):
        result = subprocess.run([exe, "modules", *args], env=dict(env, LD_DEBUG="libs"),
                                capture_output=True, text=True, timeout=30)
        assert result.returncode == 0, result.stderr[-1500:]
        return result

    def snapshot():
        return {p: digest(p) for p in [exe, package/"streaming-runtime", *(package/"active").iterdir()]}

    startup = run("list")
    listed = [row.split()[0] for row in run("list").stdout.splitlines()]
    assert len(listed) == len(set(listed)), listed
    assert {e["id"] for e in entries} <= set(listed)
    if host:
        # The embedded C API must work without a separately installed SDK.
        # Its updater sees both bootstrap libraries and linked host modules.
        assert "libstreaming_abi.so" not in startup.stderr
        inventory = json.loads(run("updater", "status").stdout)["modules"]
        assert sorted(m["id"] for m in inventory) == sorted(listed), inventory
        assert not any(m["changed"] for m in inventory), inventory
        # The runtime also advertises independently selected data and C
        # providers. These eight libraries must be owned by the bootstrap.
        required = {
            "host.video.encoder", "host.video.display", "host.audio.capture", "host.input.devices",
            "host.device.redirection", "host.protocol.apollo", "host.session.remote", "host.library.steam",
        }
        assert required <= {e["id"] for e in entries} <= required | {"host.session.seats"}
    else:
        assert {"client.video.pacing", "client.audio.output", "client.video.renderer", "client.video.decoder", "client.input.devices",
                "client.network.transport", "client.device.redirection", "client.video.repair"} <= set(listed)
    baseline = snapshot()
    for entry in entries:
        name = entry["id"]
        active = package/"active"/entry["file"]
        candidate = tmp/entry["file"]
        subprocess.run(["objcopy", "--add-section", ".test="+str(package/"components.json"),
                        package/"bundled"/entry["file"], candidate], check=True)
        assert digest(candidate) != baseline[active]
        release(argparse.Namespace(package=package, directory=tmp/name, key=key, artifact=candidate,
                                   module=name, version="0.1.1"))
        assert "available" in run("check", name).stdout
        report = json.loads(run("updater", "update", name).stdout)
        assert {m["id"] for m in report["modules"]} == set(listed)
        changed = [m for m in report["modules"] if m["changed"]]
        assert len(changed) == 1 and changed[0]["id"] == name, report
        assert changed[0]["selected"] == "0.1.1" and changed[0]["can_rollback"]
        assert "0.1.1" in run("status", name).stdout
        assert "calling init: "+str(active) in run("list").stderr
        assert snapshot() == {**baseline, active: digest(candidate)}
        run("rollback", name)
        run("list")
        assert snapshot() == baseline
        print(name, "loaded and rolled back", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path, nargs="+")
    parser.add_argument("--bin", help="client launcher filename if the package includes other executables")
    args = parser.parse_args()
    for source in args.package:
        with tempfile.TemporaryDirectory() as directory:
            test(source, Path(directory), args.bin)
