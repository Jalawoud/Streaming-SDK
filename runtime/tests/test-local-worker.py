"""Verify a local video-filter-worker/1 through the real Linux or Windows player."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import struct
import subprocess
from tempfile import TemporaryDirectory

SDK = Path(__file__).resolve().parents[2]
SAMPLE = SDK / "client/examples/render"
HELPERS = runpy.run_path(str(Path(__file__).with_name("test-isolated-providers.py")))
WINDOWS = os.name == "nt"
OWNER = "local.video-filter.highlight"
CONTRACT = "video-filter-worker/1"
CONFIG = {"highlight": True, "truncate": False}
SIDE = 256
PIXELS = SIDE * SIDE
SIZE = PIXELS * 3 // 2


def frames(active):
    for index in range(5):
        y = bytearray([16 + index]) * PIXELS
        if active:
            y[index::SIDE] = bytes([(16 + index) ^ 127]) * SIDE
        yield bytes(y) + b"\x80" * (PIXELS // 2)


def reference(program, cwd):
    header = json.dumps(dict(contract=CONTRACT, id=OWNER, settings=CONFIG,
                             width=SIDE, height=SIDE, bytes=SIZE, fps=60,
                             hdr=False, format=1), separators=(",", ":")).encode()
    records = [struct.pack("<I", len(header)), header]
    for index, frame in enumerate(frames(False)):
        records.extend((struct.pack("<4I3Q2IQ", index, 1500 * index, 1, 0,
                                   1, 2, 3, 0, 0, 0), frame))
    result = subprocess.run([program, "--fixture-reference"], input=b"".join(records),
                            cwd=cwd, capture_output=True, check=True, timeout=10)
    assert result.stdout == b"STFILT01" + b"".join(frames(True))
    print("trusted reference exact 5 frames", hashlib.sha256(result.stdout[8:]).hexdigest())


def run(player, root):
    exe = Path(shutil.copy2(player, root))
    (root / "portable.dat").touch()
    plugins = root / "core-plugins"
    plugins.mkdir()
    env = dict(os.environ, SDL_AUDIODRIVER="dummy", SDL_VIDEODRIVER="dummy", HOME=str(root),
               XDG_DATA_HOME=str(root / "data"), XDG_CONFIG_HOME=str(root / "config"),
               STREAMING_LOCAL_FIXTURE_PRIVATE="fixture", STREAMING_PLUGIN_GPU="0000:00:02.0")
    env.pop("STREAMING_CORE_SANDBOX", None)
    if WINDOWS:
        env.update(APPDATA=str(root / "roaming"), LOCALAPPDATA=str(root / "local"),
                   PATH=str(player.parent) + os.pathsep + env.get("PATH", ""))
        for name in ("SDL2.dll", "SDL3.dll", "libiconv-2.dll"):
            if (player.parent / name).is_file():
                shutil.copy2(player.parent / name, root)
    HELPERS["install"](plugins, "planar_provider.c", "planar", ["video-decode"],
                       "-DSTREAMING_FIXTURE_HEADLESS")
    HELPERS["build"](plugins, SAMPLE / "pixels.c", "core.video-render.pixels")
    shutil.copy2(SAMPLE / "video-render.pixels.json", plugins)
    clip = root / "units"
    clip.write_bytes(b"".join(bytes([0, 0, 0, 5, 0, 0, 1, 0x65, y]) for y in range(16, 21)))

    def command(*args, **options):
        result = subprocess.run([exe, *args], cwd=root, env=dict(env, **options),
                                text=True, capture_output=True, timeout=30)
        assert result.returncode == 0, result
        return result

    def manage(*args, deny=False):
        result = command("plugins", "manage", *args)
        reply = json.loads(result.stdout.splitlines()[-1])
        if deny:
            assert not reply["ok"] and reply["code"] == "invalid_package", reply
            return
        assert reply["ok"], reply.get("code")
        return reply["state"]

    def playback(state, *, disabled=False, stopped=False, native_core=False):
        options = {"STREAMING_CORE_SANDBOX": "off"} if native_core else {}
        result = command("video-fixture", clip, "--mode=256x256x60", "--profile=h264",
                         "--managed-plugins", **options)
        assert "access units 5, decoded 5, submitted 5" in result.stdout, result
        hashes = re.findall(r"SHA-256: ([0-9a-f]{64})", result.stdout)
        expected = [hashlib.sha256(b"".join(frames(v))).hexdigest() for v in (False, state)]
        assert hashes == expected, (hashes, expected, result)
        assert result.stderr.count(OWNER + ": independent SDK User worker") == int(not disabled), result
        assert result.stderr.count("video.filter.worker") == int(stopped), result
        assert ("independent SDK User media worker" in result.stderr) == (not native_core), result
        print(f"core={'trusted' if native_core else 'User'} local={'disabled' if disabled else 'User'}",
              f"filter={state} incomplete={stopped}", *hashes)

    worker = root / "highlight.worker"
    compiler = os.environ.get("CC", "gcc" if WINDOWS else "cc")
    subprocess.run([compiler, "-std=c11", "-Wall", "-Wextra", "-Werror",
                    *(["-static-libgcc", "-mconsole"] if WINDOWS else []),
                    "-I", SDK / "client/include", SDK / "runtime/native/tests/local_worker.c",
                    "-o", worker], check=True)
    print("worker SHA-256", hashlib.sha256(worker.read_bytes()).hexdigest())
    # Native execution here is an explicit reference on the disposable test
    # image. The player never executes local workers outside the sandbox.
    reference(worker, root)
    binding = root / "highlight.json"
    manifest = dict(id="core.video-filter.highlight", version="1.0.0", name="Highlight",
                    settings=[dict(key=name, kind="boolean", label=name.title(), default=value)
                              for name, value in CONFIG.items()])
    for extra in (dict(contract="video-filter/1"), dict(contract=CONTRACT, gpu="auto")):
        binding.write_text(json.dumps(dict(manifest, **extra)))
        manage("install-native", binding, worker, deny=True)
    binding.write_text(json.dumps(dict(manifest, contract=CONTRACT)))
    if WINDOWS:
        dll = root / "library.worker"
        shutil.copy2(plugins / "core.video-render.pixels.dll", dll)
        manage("install-native", binding, dll, deny=True)
    assert not manage("state")["installed"]
    installed, = manage("install-native", binding, worker)["installed"]
    assert installed["id"] == OWNER and not installed["enabled"] and installed["compatible"]
    assert installed["packageStatus"] == "local" and installed["configurable"]
    worker.unlink()
    binding.unlink()
    playback(False, disabled=True)
    manage("enable", OWNER)
    playback(True)
    playback(True, native_core=True)
    manage("configure", OWNER, '{"highlight":false}')
    playback(False)
    manage("configure", OWNER, '{"highlight":true,"truncate":true}')
    playback(False, stopped=True)
    manage("disable", OWNER)
    playback(False, disabled=True)
    assert not manage("uninstall", OWNER)["installed"]
    # Independently derive the output of the signed catalog. Include values
    # at which the two curves differ if their order is reversed.
    collection = SDK / "plugins/assets/plugin-collection"
    catalog = json.loads(json.loads((collection / "index.json").read_bytes())["catalog"])
    signed = ("tsuki.evening", "tsuki.shadow-lift")
    tables = {}
    for name in reversed(signed):
        item = next(p for p in catalog["plugins"] if p["id"] == name)
        image = (collection / "artifacts" / (item["sha256"] + ".stream")).read_bytes()
        assert hashlib.sha256(image).hexdigest() == item["sha256"]
        tables[name] = image.split(b"\n", 3)[-1][:256]
        manage("install", "streaming:collection", name)
        manage("enable", name)
    manage("configure", signed[1], '{"strength":100}')
    levels = [32, 98, 137, 158, 208]
    evening, lift = [tables[i] for i in signed]
    mapped = [lift[evening[y]] for y in levels]
    assert mapped != [evening[lift[y]] for y in levels]
    clip.write_bytes(b"".join(bytes([0, 0, 0, 5, 0, 0, 1, 0x65, y]) for y in levels))
    subprocess.run([compiler, "-std=c11", "-Wall", "-Wextra", "-Werror",
                    *(["-static-libgcc", "-mconsole"] if WINDOWS else []),
                    "-DSTREAMING_FIXTURE_LUMA=" + ",".join(map(str, mapped)),
                    "-I", SDK / "client/include", SDK / "runtime/native/tests/local_worker.c",
                    "-o", worker], check=True)
    binding.write_text(json.dumps(dict(manifest, contract=CONTRACT)))
    manage("install-native", binding, worker)
    manage("enable", OWNER)
    bundled = plugins / "video-filter.json"
    effect = dict(id="core.video-filter.planar", contract="video-filter/1",
                  name="Planar", library="core.video-decode.planar")
    bundled.write_text(json.dumps(effect))
    run_args = ("video-fixture", clip, "--mode=256x256x60", "--profile=h264",
                "--grayscale", "--managed-plugins")
    result = command(*run_args)
    before, after = hashlib.sha256(), hashlib.sha256()
    for i, (y, level) in enumerate(zip(levels, mapped, strict=True)):
        before.update(bytes([y]) * PIXELS + bytes([128]) * (PIXELS // 2))
        plane = bytearray([level]) * PIXELS
        plane[i::SIDE] = bytes([level ^ 127]) * SIDE
        plane[0] += 1
        after.update(plane + bytes([128]) * (PIXELS // 2))
    hashes = re.findall(r"SHA-256: ([0-9a-f]{64})", result.stdout)
    assert hashes == [before.hexdigest(), after.hexdigest()], (hashes, result)
    assert OWNER + ": independent SDK User worker" in result.stderr, result
    assert all("[post-process] verified " + name in result.stdout for name in signed), result
    bundled.write_text(json.dumps(dict(effect, claims={"video-filter": "exclusive"})))
    blocked = subprocess.run([exe, *run_args], cwd=root, env=env, text=True,
                             capture_output=True, timeout=30)
    assert blocked.returncode and "exclusive video-filter access" in blocked.stderr, blocked
    assert "submitted 5" not in blocked.stdout and OWNER + ":" not in blocked.stderr, blocked
    print("PASS grayscale, two signed LUTs, User worker and packaged filter", *hashes,
          "exclusive packaged owner blocks before activation")
    bundled.unlink()
    for name in (OWNER, *signed):
        manage("disable", name)
        manage("uninstall", name)
    clip.write_bytes(b"".join(bytes([0, 0, 0, 5, 0, 0, 1, 0x65, y]) for y in range(16, 21)))
    if not WINDOWS:
        # The Linux legacy library worker has no dependency imports. Its
        # core clock must still use the same epoch as frame metadata.
        env.pop("STREAMING_PLUGIN_GPU")
        library = root / "highlight.so"
        binding.write_text(json.dumps(dict(manifest, contract="video-filter/1")))
        for refuse in (False, True):
            subprocess.run([compiler, "-std=c11", "-Wall", "-Wextra", "-Werror",
                            "-shared", "-fPIC", *(["-DREFUSE_BIND"] if refuse else []),
                            "-I", SDK / "client/include", SDK / "plugins/tests/fixtures/local_clock.c",
                            "-o", library], check=True)
            manage("install-native", binding, library)
            manage("enable", OWNER)
            result = subprocess.run([exe, "video-fixture", clip, "--mode=256x256x60",
                                     "--profile=h264", "--managed-plugins"], cwd=root,
                                    env=env, text=True, capture_output=True, timeout=30)
            if refuse:
                assert result.returncode == 0 and "rejected core API binding" in result.stderr, result
                hashes = re.findall(r"SHA-256: ([0-9a-f]{64})", result.stdout)
                assert hashes == [hashlib.sha256(b"".join(frames(False))).hexdigest()] * 2, result
            else:
                assert result.returncode == 0, result
                hashes = re.findall(r"SHA-256: ([0-9a-f]{64})", result.stdout)
                assert hashes == [hashlib.sha256(b"".join(frames(v))).hexdigest()
                                  for v in (False, True)], result
            manage("disable", OWNER)
            manage("uninstall", OWNER)
        print("PASS confined library core clock, five exact frame edits, rejected bind")
    print("PASS admission, mandatory isolation, metadata, settings restart, partial reply discarded")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("qualification requires assertions")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("player", type=Path)
    parser.add_argument("--work-parent", type=Path)
    args = parser.parse_args()
    with TemporaryDirectory(dir=args.work_parent) as temp:
        run(args.player.resolve(), Path(temp).resolve())
