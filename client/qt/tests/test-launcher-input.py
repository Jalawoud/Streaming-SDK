"""Exercise Qt's signed launcher-input/1 ABI with the application's own Linux companion."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[2] / "modules"))
from publish import publish

NAME = "client.launcher.input"


def build(tmp, project):
    directory = tmp / project.stem
    directory.mkdir()
    subprocess.run(["qmake6", project], cwd=directory, check=True)
    subprocess.run(["make", "-s", "-j2"], cwd=directory, check=True)
    return directory


def test(tmp, backend):
    probe = build(tmp, HERE / "launcher_input_probe.pro") / "launcher_input_probe"
    provider = build(tmp, HERE.parent / "launcher_input.pro") / "libstreaming_launcher_input.so"
    key = tmp / "test.pem"
    subprocess.run(["openssl", "genpkey", "-algorithm", "Ed25519", "-out", key], check=True)
    public = subprocess.check_output(["openssl", "pkey", "-in", key, "-pubout", "-outform", "der"])
    feed, cfg = tmp / "feed", tmp / "modules.json"
    cfg.write_text(json.dumps({NAME: dict(repository=str(feed), key=public[-32:].hex(), native=True)}))
    env = dict(os.environ, STREAMING_MODULES=str(cfg), HOME=str(tmp), QT_QPA_PLATFORM="offscreen",
               XDG_CONFIG_HOME=str(tmp / "cfg"), XDG_DATA_HOME=str(tmp / "data"))

    def modules(*args):
        return subprocess.check_output([backend, "modules", *args], env=env, text=True, timeout=30)

    def check(mode):
        subprocess.run([probe, backend, mode], env=env, timeout=20, check=True)

    entries = [row.split() for row in modules("list").splitlines()]
    (entry,) = [row for row in entries if row[0] == NAME]
    _, contract, target, version = entry
    assert contract == "launcher-input/1"
    major = int(version.split(".")[0]) + 1
    check("bundled")
    check("inspector")
    for number, (mode, flags) in enumerate([("fixture", []), ("bundled", ["-DABI=2"]),
                                             ("poll-error", ["-DBAD_POLL"]), ("production", [])]):
        library = provider
        if mode != "production":
            library = tmp / "fixture.so"
            subprocess.run(["cc", "-std=c11", "-shared", "-fPIC", *flags,
                            HERE / "launcher_input_fixture.c", "-o", library], check=True)
        publish(feed, key, library, NAME, contract, target, f"{major}.0.{number}")
        modules("update", NAME)
        check(mode)
        if mode == "fixture":
            selected = Path(json.loads(modules("launcher-path", NAME)))
            assert selected.is_relative_to(tmp)
            selected.write_bytes(selected.read_bytes() + b"corrupt")
            check("bundled")
            selected.write_bytes(library.read_bytes())
        modules("rollback", NAME)
        check("bundled")
        print("Passed", mode, "and rollback")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", type=Path)
    with tempfile.TemporaryDirectory() as directory:
        test(Path(directory), parser.parse_args().backend.resolve())
