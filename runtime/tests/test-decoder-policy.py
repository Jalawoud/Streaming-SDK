"""Exercise one independent decoder policy in trusted and SDK User modes.

Pass the Linux or Windows GNU backend executable. Add --hardware to require
actual hardware output. On Linux --vaapi can name one absolute render node.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time

SDK = Path(__file__).resolve().parents[2]
EXAMPLES = SDK / "client/examples/decoder"
CLIP = SDK / "runtime/assets/demo-4k60.h264au"
WINDOWS = os.name == "nt"


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def run(root, player, hardware, device, manager, effects):
    plugins = root / "core-plugins"
    plugins.mkdir()
    exe = Path(shutil.copy2(player, root))
    (root / "portable.dat").touch()
    env = dict(os.environ, HOME=str(root), XDG_CONFIG_HOME=str(root / "config"),
               XDG_DATA_HOME=str(root / "data"), XDG_CACHE_HOME=str(root / "cache"),
               SDL_VIDEODRIVER="dummy", SDL_AUDIODRIVER="dummy")
    env.pop("STREAMING_MODULES", None)
    if WINDOWS:
        for name in ("SDL2.dll", "SDL3.dll", "libiconv-2.dll"):
            if (player.parent / name).is_file():
                shutil.copy2(player.parent / name, root)
        env.update(APPDATA=str(root / "roaming"), LOCALAPPDATA=str(root / "local"),
                   PATH=str(player.parent) + os.pathsep + env.get("PATH", ""))
    flags = ["-static-libgcc", "-Wl,--no-undefined"] if WINDOWS else ["-fPIC", "-Wl,-z,defs"]
    libraries = {}

    def build(role, source):
        library = plugins / (role + (".dll" if WINDOWS else ".so"))
        subprocess.run([os.environ.get("CC", "gcc" if WINDOWS else "cc"), "-std=c11", "-O2",
                        "-Wall", "-Wextra", "-Werror", "-shared", *flags, "-I",
                        SDK / "client/include", source, "-o", library], check=True)
        libraries[library] = sha(library)

    build("core.video-decode.policy", EXAMPLES / "policy.c")
    if effects:
        draw = EXAMPLES.parent / "draw"
        build("core.video-draw.plan", draw / "plan.c")
        build("core.video-draw.upscale", draw / "cooperate/upscale.c")
        for name in ("plan", "upscale"):
            shutil.copy2(draw / "cooperate" / f"video-draw.{name}.json", plugins)
    for path in (exe, *libraries, CLIP):
        print(path.name, "SHA-256", sha(path))
    binding = plugins / "video-decode.policy.json"
    config = json.loads((EXAMPLES / binding.name).read_text())
    if manager:
        binding.write_text(json.dumps(config))
        private = root / "manager-data"
        private.mkdir()
        manager = manager.resolve(strict=True)
        command = root / "select"
        subprocess.run([os.environ.get("CC", "cc"), "-std=c11", "-Wall", "-Wextra",
                        "-Werror", "-I", SDK / "client/include", EXAMPLES / "select.c",
                        manager, "-Xlinker", "-rpath", "-Xlinker", manager.parent, "-o", command],
                       check=True)
        subprocess.run([command, private, plugins], cwd=root, env=env, check=True, timeout=15)
    vaapi = [] if WINDOWS else ["--vaapi=" + str(device) if device else "--vaapi"]
    fixture = ["video-fixture", CLIP, "--profile=h264", "--mode=3840x2160x60"]
    video = [*fixture, "--planar-only"]
    references = {}
    for isolated in (False, True):
        if isolated:
            env.pop("STREAMING_CORE_SANDBOX", None)
        else:
            env["STREAMING_CORE_SANDBOX"] = "off"
        print("SDK User" if isolated else "trusted")

        def command(mode, args, *, failure=None, present=False):
            config["settings"][0]["default"] = mode
            binding.write_text(json.dumps(config))
            assert all(sha(path) == digest for path, digest in libraries.items())
            environment = env.copy()
            if present:
                environment.update(SDL_VIDEODRIVER="offscreen", SDL_RENDER_DRIVER="opengl")
            started = time.monotonic()
            result = subprocess.run([exe, *args], cwd=root, env=environment, capture_output=True,
                                    text=True, timeout=60)
            log = result.stdout + result.stderr
            print(f"{mode}, {args[-1]}, elapsed {time.monotonic() - started:.3f}s")
            print(log.strip())
            assert ("independent SDK User media worker" in log) == isolated, log
            assert ("native core plugins have full client access" in log) != isolated, log
            if failure is not None:
                assert result.returncode > 0 and failure in log, log
                assert "device opened" not in log and "canonical planar" not in log, log
            else:
                assert result.returncode == 0, log
            return log

        check = command("Adaptive", ["plugins", "check-media"])
        assert f"checked {len(libraries)} package media providers" in check
        for requirement, policy in (("software", "Hardware only"), ("hardware", "Software only")):
            command(policy, [*video, "--decoder=" + requirement],
                    failure="decoder policy declined or exceeded")
        if not WINDOWS:
            # No Linux DRM probing is authorized by the package alone.
            command("Hardware only", [*video, "--decoder=auto"],
                    failure="decoder policy declined or exceeded")
            # A named device cannot be replaced by another one. Software
            # recovery is allowed only when the policy retained that class.
            absent = [*video, "--vaapi=" + str(root / "no-device"), "--decoder=auto"]
            command("Hardware only", absent,
                    failure="required hardware decoder could not open the selected profile")
            fallback = command("Adaptive", absent)
            assert "offered classes 3, selected 3" in fallback, fallback
            assert "device opened" not in fallback and "software FFmpeg" in fallback, fallback
            assert "verified 60 software outputs" in fallback, fallback

        # Allow both classes. Only the plugin's setting changes the selection.
        # In the software-only test no hardware decoder is ever opened.
        cases = [("Software only", "software", 1)]
        if hardware:
            cases.append(("Hardware only", "hardware", 2))
        for policy, backend, selected in cases:
            log = command(policy, [*video, *vaapi, "--decoder=auto"])
            assert f"offered classes 3, selected {selected}" in log, log
            assert "access units 60, decoded 60, no presentation" in log, log
            assert f"verified 60 {backend} outputs" in log, log
            if backend == "hardware":
                assert "output frame leases acquired 60, released 60" in log, log
                assert ("D3D11VA" if WINDOWS else "VA-API") + " device opened" in log, log
            else:
                assert "device opened" not in log and "software FFmpeg" in log, log
            hashes = re.findall(r"SHA-256: ([0-9a-f]{64})", log)
            assert len(hashes) == 2 and hashes[0] == hashes[1], log
            assert references.setdefault(backend, hashes[0]) == hashes[0], log
            if backend == "software" and not WINDOWS:
                assert re.findall(r"SHA-256: ([0-9a-f]{64})", fallback) == hashes, fallback
        if effects:
            log = command("Adaptive", [*fixture, *vaapi, "--decoder=auto"], present=True)
            assert log.count("independent SDK User media worker") == (3 if isolated else 0), log
            assert "offered classes 3, selected 3" in log, log
            for path in libraries:
                assert "opened " + path.stem + " (" in log, log
            assert "SDL window initialized (offscreen, opengl renderer)" in log, log
            presenter = re.search(r"trusted GL effect presenter: (.+)", log)
            assert presenter, log
            driver = presenter.group(1).lower()
            assert not any(word in driver for word in (
                "llvmpipe", "softpipe", "software", "swrast", "swiftshader",
            )), log
            assert any(word in driver for word in ("nvidia", "intel", "radeon", "amd ", "nouveau")), log
            assert "hardware frame verified and downloaded" in log, log
            assert "video totals: access units 60, decoded 60, submitted 60" in log, log
            assert "submitted luma changes: 59" in log, log
            assert "output frame leases acquired 60, released 60" in log, log
            hashes = re.findall(r"SHA-256: ([0-9a-f]{64})", log)
            assert hashes == [references["hardware"]] * 2, log
    print("Same binary and planar output in both modes", references)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("player", type=Path)
    parser.add_argument("--hardware", action="store_true")
    parser.add_argument("--effects", action="store_true",
                        help="also combine VA-API with two offscreen OpenGL effect plans on Linux")
    parser.add_argument("--vaapi", type=Path)
    parser.add_argument("--manager-lib", type=Path,
                        help="Linux shared library for an additional C API check")
    args = parser.parse_args()
    if not WINDOWS and sys.platform != "linux":
        parser.error("requires Linux or Windows")
    if args.vaapi and (WINDOWS or not args.hardware or not args.vaapi.is_absolute()):
        parser.error("--vaapi requires an absolute render node and --hardware on Linux")
    if args.manager_lib and WINDOWS:
        parser.error("--manager-lib requires Linux")
    if args.effects and not args.vaapi:
        parser.error("--effects requires --hardware and --vaapi on Linux")
    if not __debug__:
        parser.error("verification requires Python assertions")
    with tempfile.TemporaryDirectory(prefix="sdk-decoder-") as folder:
        run(Path(folder), args.player.resolve(strict=True), args.hardware, args.vaapi,
            args.manager_lib, args.effects)
