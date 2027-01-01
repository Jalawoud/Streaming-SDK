"""Compare digest and direct Vulkan playback of a Linux PyroWave motion clip.

Run inside a private Wayland or X11 display. Generate the input with
modules/client/pyro/fixture.cpp using arguments 0 1 motion.pyro motion.
This checks renderer submissions and sandbox composition, not display timing.
"""
import argparse
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile


def test(binary, clip, root):
    sdk = Path(__file__).resolve().parents[2]
    plugins = root / "core-plugins"
    plugins.mkdir()
    (root / "portable.dat").touch()
    player = shutil.copy2(binary.resolve(), root / "streaming-client")
    bindings = {
        "video-decode.policy": ("decoder/policy", "decoder"),
        "video-draw.plan": ("draw/plan", "draw/cooperate"),
        "video-draw.upscale": ("draw/cooperate/upscale", "draw/cooperate"),
    }
    examples = sdk / "client/examples"
    for name, (source, directory) in bindings.items():
        subprocess.run([os.environ.get("CC", "cc"), "-std=c11", "-O2", "-shared", "-fPIC",
                        "-Wl,-z,defs", "-Wall", "-Wextra", "-Werror", "-I", sdk / "client/include",
                        examples / f"{source}.c", "-o", plugins / f"core.{name}.so"], check=True)
        shutil.copy2(examples / directory / f"{name}.json", plugins)
    env = dict(os.environ, HOME=str(root), XDG_CONFIG_HOME=str(root / "config"),
               XDG_DATA_HOME=str(root / "data"), SDL_AUDIODRIVER="dummy", SDL_JOYSTICK_HIDAPI="0")
    env.pop("STREAMING_CORE_SANDBOX", None)
    env.pop("STREAMING_MODULES", None)

    def play(*options):
        run = subprocess.run([player, "video-fixture", clip.resolve(), "--mode=3840x2160x120",
                              "--profile=pyrowave-444", "--decoder=hardware", "--absolute-pacing",
                              "--presentation=borderless,0,0", *options], env=env, timeout=120,
                             stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        print(run.stdout, end="", flush=True)
        run.check_returncode()
        for name in bindings:
            assert f"core.{name}: independent SDK User media worker" in run.stdout
            assert f"[provider] opened core.{name} " in run.stdout
        return run.stdout

    verify = play()
    assert "GPU-resident PyroWave" not in verify and "planar upload" in verify
    hashes = re.findall(r"SHA-256: ([a-f0-9]{64})", verify)
    assert len(hashes) == 2 and hashes[0] == hashes[1]
    assert "output frame leases acquired 5, released 5" in verify
    timed = play("--benchmark-seconds=1")
    assert "GPU-resident PyroWave 3840x2160 4:4:4" in timed
    assert "planar upload" not in timed and "SHA-256:" not in timed
    assert "fixture benchmark: requested 120, access units 120, decoded 120, submitted 120," in timed
    assert "fixture effect plans: applied=120 sharp=120 deband=120 dither=120" in timed
    print("PASS PyroWave planar digests and direct benchmark with three isolated providers")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("player", type=Path)
    parser.add_argument("clip", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as work:
        test(args.player, args.clip, Path(work))
