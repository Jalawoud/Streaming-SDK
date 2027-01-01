"""Compare installed native video modules and isolated stock policies on glibc Linux."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "modules"))
from publish import publish


def check(tmp, backend, artifacts, decoder):
    app = tmp / "streaming-client"
    shutil.copy2(backend, app)
    original = hashlib.sha256(app.read_bytes()).digest()
    plugins = tmp / "core-plugins"
    plugins.mkdir()
    key = tmp / "test.key"
    subprocess.run(["openssl", "genpkey", "-algorithm", "Ed25519", "-out", key], check=True)
    pub = subprocess.check_output(["openssl", "pkey", "-in", key, "-pubout", "-outform", "der"])
    config = tmp / "pins.json"
    pins = {}
    env = {k: v for k, v in os.environ.items() if not k.startswith("STREAMING_")}
    env.update(STREAMING_MODULES=str(config), HOME=str(tmp), XDG_CONFIG_HOME=str(tmp / "cfg"),
               XDG_DATA_HOME=str(tmp / "data"), XDG_CACHE_HOME=str(tmp / "cache"),
               SDL_VIDEODRIVER="dummy", SDL_RENDER_DRIVER="software", SDL_AUDIODRIVER="dummy")

    def run(mode, *args, trace=False):
        context = dict(env, STREAMING_CORE_SANDBOX=mode)
        if trace:
            context["LD_DEBUG"] = "libs"
        result = subprocess.run([app, *args], env=context, cwd=tmp, text=True, capture_output=True,
                                timeout=35)
        if result.returncode:
            diagnostic = [s for s in result.stderr.splitlines() if not s.lstrip()[:1].isdigit()]
            raise RuntimeError((args, result.returncode, result.stdout, diagnostic[-12:]))
        return result

    def updater(mode, *args):
        report = json.loads(run(mode, "modules", "updater", *args).stdout)
        return {row["id"]: row for row in report["modules"]}

    def install(name, library, contract):
        pins[name] = dict(repository=str(tmp / name), key=pub[-32:].hex(), native=True)
        config.write_text(json.dumps(pins))
        row = updater("off", "status")[name]
        assert row["contract"] == contract, row
        version = str(int(row["bundled"].split(".")[0]) + 1) + ".0.0"
        publish(tmp / name, key, library, name, contract, row["target"], version)
        updated = updater("off", "update", name)[name]
        assert updated["changed"] and updated["selected"] == version and not updated["error"], updated
        staged = updater("on", "status")[name]
        assert staged["requires_native_mode"] and staged["selected"] == version, staged
        digest = hashlib.sha256(library.read_bytes()).hexdigest()
        installed = tmp / "pins.installed" / name / row["target"] / (digest + ".so")
        assert installed.read_bytes() == library.read_bytes()
        print("Selected", name, contract, version, digest)
        return installed

    def rollback(name):
        rolled = updater("off", "rollback", name)[name]
        assert rolled["changed"] and rolled["selected"] == rolled["bundled"], rolled

    if decoder:
        name = "client.video.decoder"
        installed = install(name, decoder, "ffmpeg-decoder/1")
        clip = Path(__file__).resolve().parents[1] / "assets/sweep-720p.h264au"
        baseline = None
        for state, mode in (("signed", "off"), ("isolated", "on"), ("rollback", "off")):
            if state == "rollback":
                rollback(name)
            result = run(mode, "video-fixture", clip, "--profile=h264", "--mode=1280x720x60",
                         "--decoder=software", trace=True)
            assert ("calling init: " + str(installed) in result.stderr) == (state == "signed")
            assert "client.video.decoder unavailable" not in result.stderr
            frame, = (line for line in result.stdout.splitlines() if line.startswith("canonical planar"))
            assert "offline fixture stopped: decoder and SDL window released" in result.stdout
            if baseline is None:
                baseline = frame
            assert frame == baseline
            print("PASS", name, "ffmpeg-decoder/1", state, frame)

    for kind, owner in (("pacing", "core.vrr"), ("repair", "core.video-repair.fsr3")):
        name = "client.video." + kind
        descriptor = artifacts / ("video-" + kind + ".json")
        library = artifacts / (owner + ".so")
        shutil.copy2(descriptor, plugins)
        shutil.copy2(library, plugins)
        installed = install(name, library, "video-" + kind + "/1")

        # Glibc reports the exact selected image's initialization. Merely
        # finding the plugin ID in a successful preflight is insufficient.
        command = (["check-pacing", "--require-timing-proposals"] if kind == "pacing"
                   else ["check-media"])
        for mode in ("off", "on"):
            result = run(mode, "plugins", *command, trace=True)
            assert owner in result.stdout + result.stderr
            assert ("calling init: " + str(installed) in result.stderr) == (mode == "off")
            if mode == "on":
                assert "calling init: " + str(plugins / library.name) not in result.stderr
                assert "WARNING: native core plugins" not in result.stderr
            print("PASS", name, "video-" + kind + "/1", "sandbox", mode,
                  "signed library loaded" if mode == "off" else "native selection inactive")
        rollback(name)
        result = run("off", "plugins", *command, trace=True)
        assert "calling init: " + str(installed) not in result.stderr
        assert "calling init: " + str(plugins / library.name) in result.stderr
        print("PASS", name, "rollback loaded packaged library")
    assert hashlib.sha256(app.read_bytes()).digest() == original


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", type=Path)
    parser.add_argument("artifacts", type=Path, help="directory containing both .so files and bindings")
    parser.add_argument("--decoder", type=Path, help="client.video.decoder.so from modules/build-codecs.sh")
    if not __debug__:
        parser.error("Python assertions are required")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as folder:
        check(Path(folder), args.backend.resolve(), args.artifacts.resolve(), args.decoder)
