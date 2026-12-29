"""Check linked and isolated Qt table consumers, optionally with local signed role packages."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "modules"))
from publish import publish

ROLES = ("client.worker.launcher-input", "client.worker.launcher-ui")


def test(tmp, backend, probe, artifacts):
    env = {k: v for k, v in os.environ.items() if not k.startswith("STREAMING_")}
    cfg = tmp / "pins.json"
    cfg.write_text("{}")
    env.update(HOME=str(tmp), XDG_DATA_HOME=str(tmp / "data"), XDG_CACHE_HOME=str(tmp / "cache"),
               XDG_CONFIG_HOME=str(tmp / "config"), LOCALAPPDATA=str(tmp), APPDATA=str(tmp),
               TMPDIR=str(tmp), TMP=str(tmp), TEMP=str(tmp), QT_QPA_PLATFORM="offscreen",
               STREAMING_MODULES=str(cfg), STREAMING_CORE_SANDBOX="on")
    original = hashlib.sha256(backend.read_bytes()).digest()

    def check(mode):
        sandbox = "off" if mode == "native" else "on"
        subprocess.run([probe, backend, mode], cwd=tmp, env=dict(env, STREAMING_CORE_SANDBOX=sandbox),
                       timeout=180, check=True)
        assert hashlib.sha256(backend.read_bytes()).digest() == original

    def updater(*action):
        rows = subprocess.check_output([backend, "modules", "updater", *action], cwd=tmp,
                                       env=env, timeout=30)
        return {row["id"]: row for row in json.loads(rows)["modules"] if row["id"] in ROLES}

    check("native")
    check("bundled")
    if not artifacts:
        return

    # The local feed, test signing key and application's private update state
    # are all discarded when the test exits. No network repository is needed.
    key = tmp / "test.pem"
    subprocess.run(["openssl", "genpkey", "-algorithm", "Ed25519", "-out", key], check=True)
    public = subprocess.check_output(["openssl", "pkey", "-in", key, "-pubout", "-outform", "der"])
    cfg.write_text(json.dumps({name: dict(key=public[-32:].hex(), native=True, repository=str(tmp / name))
                               for name in ROLES}))
    rows = updater("status")
    assert set(rows) == set(ROLES)
    images = {}
    for name, row in rows.items():
        assert row["configured"] and row["contract"] == "client-worker/3"
        images[name] = artifacts / (name + "--" + row["target"] + ".bin")
        print(name, row["contract"], row["target"], hashlib.sha256(images[name].read_bytes()).hexdigest(),
              flush=True)

    def issue(name, image, version):
        publish(tmp / name, key, image, name, rows[name]["contract"], rows[name]["target"], version)
        return updater("update", name)[name]

    for name, wrong in zip(ROLES, reversed(ROLES)):
        assert issue(name, images[wrong], "1.1.0")["error"]
        print(name, "refused signed package for", wrong, flush=True)
    check("bundled")
    for name in ROLES:
        result = issue(name, images[name], "2.0.0")
        assert result["changed"] and result["can_rollback"] and not result["error"], result
        print(name, "accepted signed role 2.0.0", flush=True)
    check("signed")
    for name in ROLES:
        assert updater("rollback", name)[name]["changed"]
        print(name, "rolled back", flush=True)
    check("bundled")
    print("PASS both signed launcher pins, cross-role rejection, observed Qt effects and rollback",
          flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", type=Path)
    parser.add_argument("probe", type=Path)
    parser.add_argument("--artifacts", type=Path, help="Directory with the two client-worker/3 packages")
    args = parser.parse_args()
    if not __debug__:
        parser.error("Python assertions are required")
    with tempfile.TemporaryDirectory() as directory:
        test(Path(directory), args.backend.resolve(), args.probe.resolve(),
             args.artifacts.resolve() if args.artifacts else None)
