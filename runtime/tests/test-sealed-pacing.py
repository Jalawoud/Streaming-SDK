"""The real pacing broker and User worker on Linux, signed App Sandbox on macOS."""
import argparse
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile

SDK = Path(__file__).resolve().parents[2]
MAC = sys.platform == "darwin"
TOOLS = runpy.run_path(str(SDK / "runtime/tools/package-apple-media.py"))
CASE = "plugins::external::sealed_pacing::tests::isolated_framed_pacing"


def build(folder):
    sources = SDK / "runtime/native/tests"
    common = ["-I../client/include", "-Inative", "-O2", "-DSTREAMING_TEST_PROPOSALS", "-fPIC"]
    shared = ["-dynamiclib"] if MAC else ["-shared"]
    policy = folder / ("policy.dylib" if MAC else "core.vrr.example.so")
    harness = folder / ("harness.dylib" if MAC else "harness.so")
    host = folder / "host.o"

    def compile_command(command):
        subprocess.run(command, cwd=SDK / "runtime", check=True, timeout=120)

    compile_command(["cc", "-std=c11", *common, *shared, sources / "pacing_callbacks.c", "-o", policy])
    compile_command(["cc", "-std=c11", *common, "-c", sources / "pacing_host.c", "-o", host])
    flags = subprocess.check_output(["pkg-config", "--cflags", "libavutil", "sdl2"], text=True).split()
    compile_command(["clang++", "-std=c++17", *common, *shared, *flags, "-fvisibility=hidden",
                     *([] if MAC else ["-Wl,-z,defs", "-Wl,-Bsymbolic"]),
                     sources / "sealed_pacing.cpp", "../modules/client/pacing_broker.cpp",
                     host, "-o", harness])
    return policy


def preflight(player, folder, env, policy):
    root = folder / "app"
    plugins = root / "core-plugins"
    plugins.mkdir(parents=True)
    backend = Path(shutil.copy2(player, root / "streaming-client"))
    (root / "portable.dat").touch()
    binding = json.loads((SDK / "modules/client/core-vrr/video-pacing.json").read_text())
    binding["id"] = "core.vrr.example"
    (plugins / "video-pacing.json").write_text(json.dumps(binding))
    image = plugins / "core.vrr.example.media"
    raw = plugins / "core.vrr.example.dylib"

    def check(ok, message, **override):
        result = subprocess.run([backend, "plugins", "check-pacing", "--require-timing-proposals"],
                                env=dict(env, **override), cwd=root, text=True, capture_output=True, timeout=15)
        assert (result.returncode == 0) == ok and message in result.stderr, result
        print("PASS" if ok else "DENY", message)

    shutil.copyfile(policy, raw)
    check(False, "sealed Apple")
    shutil.copyfile(folder / image.name, image)
    check(False, "ambiguous")
    raw.unlink()
    check(True, "timing proposals true")
    check(False, "require App Sandbox", STREAMING_CORE_SANDBOX="off")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runtime_test", type=Path, help="client runtime lib test executable")
    parser.add_argument("--player", type=Path, required=MAC)
    args = parser.parse_args()
    if not __debug__ or not (MAC or sys.platform == "linux"):
        parser.error("requires Linux or macOS with assertions enabled")
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        policy = build(root)
        env = dict(os.environ, HOME=str(root), XDG_DATA_HOME=str(root), XDG_CONFIG_HOME=str(root),
                   SDL_AUDIODRIVER="dummy", SDL_VIDEODRIVER="dummy", SDL_JOYSTICK_HIDAPI="0",
                   STREAMING_TEST_PACING_FIXTURES=str(root), STREAMING_SDK_REQUIRE_BWRAP="1")
        for name in ("STREAMING_CORE_SANDBOX", "STREAMING_MODULES", "STREAMING_TEST_PACING_FAULT"):
            env.pop(name, None)
        for fault in (None, "STALE", "WRONG_OP", "TRUNCATE", "OVERSIZE", "TIMEOUT"):
            helper = root / (fault or "timing-worker")
            if fault:
                subprocess.run(["cc", "-std=c11", "-O2", "-D" + fault,
                                SDK / "runtime/native/tests/sealed_pacing_fault.c", "-o", helper], check=True)
                env["STREAMING_TEST_PACING_FAULT"] = fault
            else:
                TOOLS["build_pacing"](helper)
            if MAC:
                image = root / "core.vrr.example.media"
                image.unlink(missing_ok=True)
                TOOLS["package"](helper, policy, image, "-")
                if not fault:
                    preflight(args.player.resolve(), root, env, policy)
            else:
                env["STREAMING_TEST_SEALED_PACING"] = str(helper)
            result = subprocess.run([args.runtime_test.resolve(), "--ignored", "--exact", CASE,
                                     "--test-threads=1", "--nocapture"], env=env, cwd=root, text=True,
                                    capture_output=True, timeout=40)
            print(result.stdout, result.stderr)
            assert not result.returncode and "1 passed; 0 failed" in result.stdout, result
            assert "PASS denied role" in result.stderr
            expected = {
                None: "PASS private callback table",
                "STALE": "invalid or stale pacing reply",
                "WRONG_OP": "invalid or stale pacing reply",
                "TRUNCATE": "media worker closed during reply",
                "OVERSIZE": "oversized media worker reply",
                "TIMEOUT": "PASS stalled provider retired in",
            }
            assert expected[fault] in result.stderr, result
            assert "invalid pacing request lengths" in result.stderr, result
            if not fault:
                assert "retiring private timing worker: pacing worker unavailable" in result.stderr
            print("PASS", fault or "sealed pacing callbacks")


if __name__ == "__main__":
    main()
