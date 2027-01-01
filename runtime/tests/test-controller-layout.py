"""SDK client ABI, packaged client and optional Qt controller layout qualification.

Run with an all-feature client ABI, the backend executable and no physical
gamepads. Linux uses SDL3 through SDL2-compat and a Qt probe. On Windows pass
--prebuilt with fixture.exe (controller_layout.c) and assist-package/.
"""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

SDK = Path(__file__).resolve().parents[2]


def main():
    if not __debug__:
        raise SystemExit("Python assertions required")
    parser = argparse.ArgumentParser()
    parser.add_argument("abi", type=Path)
    parser.add_argument("player", type=Path)
    parser.add_argument("--prebuilt", type=Path)
    args = parser.parse_args()
    if (os.name == "nt") != bool(args.prebuilt):
        parser.error("--prebuilt is required on Windows and only supported there")
    libdir = args.abi.resolve().parent
    with tempfile.TemporaryDirectory(prefix="controller-layout-") as temp:
        root = Path(temp)
        env = dict(os.environ, HOME=temp, XDG_CONFIG_HOME=str(root / "config"),
                   XDG_DATA_HOME=str(root / "data"), SDL_AUDIODRIVER="dummy",
                   SDL_VIDEODRIVER="dummy")
        env.pop("TEST_SINGLE_PAD", None)
        env.pop("STREAMING_CORE_SANDBOX", None)
        player = Path(shutil.copy2(args.player, root))
        probe = None
        if args.prebuilt:
            tool = Path(shutil.copy2(args.prebuilt / "fixture.exe", root))
            shutil.copy2(args.abi, root)
            (root / "portable.dat").touch()
            env["USERPROFILE"] = temp
            for name, variant in [("APPDATA", "Roaming"), ("LOCALAPPDATA", "Local")]:
                folder = root / "AppData" / variant
                folder.mkdir(parents=True)
                env[name] = str(folder)
            for key in ("SDL_XINPUT_ENABLED", "SDL_DIRECTINPUT_ENABLED", "SDL_JOYSTICK_RAWINPUT",
                        "SDL_JOYSTICK_WGI", "SDL_JOYSTICK_HIDAPI"):
                env[key] = "0"
        else:
            tool = root / "fixture"
            subprocess.run(["cc", "-std=c11", "-shared", "-fPIC",
                            SDK / "runtime/src/input/sdl/snapshot/virtual.c",
                            "-lSDL3", "-o", root / "virtual.so"], check=True)
            subprocess.run(["cc", "-std=c11", "-Wall", "-Wextra", "-Werror", "-pedantic",
                            "-I", SDK / "abi/include", SDK / "runtime/tests/fixtures/controller_layout.c",
                            args.abi.resolve(), f"-Wl,-rpath,{libdir}", "-lSDL2", "-o", tool], check=True)
            probe = root / "qt-probe"
            flags = subprocess.check_output(["pkg-config", "--cflags", "--libs", "Qt6Gui", "sdl3"],
                                            text=True).split()
            subprocess.run(["c++", "-std=c++17", "-fPIC", "-Wall", "-Wextra", "-Werror",
                            "-DLAUNCHER_SDL_GAMEPAD", SDK / "client/qt/tests/controller_policy.cpp",
                            *flags, "-o", probe], check=True)
            subprocess.run([probe, player], check=True, env=env, timeout=15)

        def run(cmd, payload=None, *, single=False, reject=False):
            result = subprocess.run([tool, cmd], cwd=root, env=dict(env, TEST_SINGLE_PAD="1") if single else env,
                                    input=json.dumps(payload) if payload else None, text=True,
                                    capture_output=True, timeout=10)
            if reject:
                assert result.returncode == 1 and not result.stdout, result
                return
            assert result.returncode == 0, result.stderr
            return json.loads(result.stdout)

        get, save = "ui-controllers-v1", "ui-controllers-set-v1"
        initial = run(get)
        assert set(initial) == {"controllers"}
        first, second = initial["controllers"]
        assert first["id"] != second["id"]
        for pad in (first, second):
            assert re.fullmatch("[0-9a-f]{32}", pad["id"])
            assert set(pad) == {"id", "family", "visible", "telemetry", "telemetryAvailable"}
            assert pad["family"] == "playstation" and pad["visible"]
            assert not pad["telemetry"] and not pad["telemetryAvailable"]
        edits = [dict(id=second["id"], visible=True), dict(id=first["id"], visible=False)]
        request = dict(controllers=edits)
        run(save, request, reject=True, single=True)
        run(save, dict(controllers=[edits[0], edits[0]]), reject=True)
        run(save, dict(controllers=[dict(edits[0], telemetry=True), edits[1]]), reject=True)
        run(save, dict(controllers=[dict(edits[0], path="/dev/fixture"), edits[1]]), reject=True)
        result = run(save, request)
        assert [p["visible"] for p in result["controllers"]] == [True, False]
        assert result == run(get)
        run(save, request, reject=True)
        assert not run(get, single=True)["controllers"][0]["visible"]
        if probe:
            subprocess.run([probe, tool, "--saved"], cwd=root, env=env, check=True, timeout=15)
        policy = run("ui-controller-policy-v1")
        assert set(policy) == {"salt", "controllers"}
        for pad in result["controllers"]:
            assert pad["id"] not in json.dumps(policy)
        print("Two identical SDL virtual pads persisted across separate client processes")

        plugins = root / "core-plugins"
        plugins.mkdir()
        if args.prebuilt:
            sample = args.prebuilt / "assist-package"
            binary = plugins / "core.controller-source.assist.dll"
            shutil.copy2(sample / binary.name, binary)
            shutil.copy2(sample / "controller-source.json", plugins)
        else:
            sample = SDK / "client/examples/controllers"
            shutil.copy2(sample / "controller-source.assist.json", plugins / "controller-source.json")
            binary = plugins / "core.controller-source.assist.so"
            subprocess.run(["cc", "-std=c11", "-shared", "-fPIC", "-I", SDK / "client/include",
                            sample / "assist.c", "-o", binary], check=True)
        active = run(get)
        assert active["provider"] == "core.controller-source.assist"
        assert not any(p["telemetryAvailable"] for p in active["controllers"])
        stale = dict(controllers=[dict(id=p["id"], visible=p["visible"]) for p in active["controllers"]])
        manifest = plugins / "controller-source.json"
        release = json.loads(manifest.read_text())
        release["version"] = "1.0.1"
        manifest.write_text(json.dumps(release))
        run(save, stale, reject=True)
        active = run(get)
        stale = dict(controllers=[dict(id=p["id"], visible=p["visible"]) for p in active["controllers"]])
        # A changed image at the same installed name must expire every alias.
        with binary.open("ab") as stream:
            stream.write(b"fixture update")
        run(save, stale, reject=True)
        assert run(get)["controllers"][0]["id"] != active["controllers"][0]["id"]
        print("Rejected stale device sets, duplicate IDs, unauthorized sensors, changed release and replaced package")
        for mode in ("native", "isolated"):
            flags = dict(env, STREAMING_CORE_SANDBOX="off") if mode == "native" else env
            for client in (player, tool):
                status = subprocess.run([client, "input-status"], env=flags, cwd=root,
                                        capture_output=True, text=True, timeout=15)
                log = status.stdout + status.stderr
                assert "core.controller-source.assist" in log, log
                assert ("SDK User media worker" in log) == (mode == "isolated"), log
                if client == tool:
                    assert status.returncode == 0, log
                    hidden = subprocess.run([client, "input-status"], env=dict(flags, TEST_SINGLE_PAD="1"),
                                            cwd=root, capture_output=True, text=True, timeout=15)
                    assert hidden.returncode == 1 and "No mapped gamepad connected" in hidden.stderr, hidden
                else:
                    # Virtual pads cannot cross into a separate application.
                    assert status.returncode == 1 and "No mapped gamepad connected" in log, log
            print(f"Packaged {player.name} selected assist, reported no hardware. "
                  f"Embedded CLI reported the visible virtual device ({mode}).")


if __name__ == "__main__":
    main()
