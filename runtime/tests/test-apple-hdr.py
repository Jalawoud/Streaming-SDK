"""Exercise the packaged effect and Metal fallback on an awake HDR Mac.

Arguments are a client executable, a Scaler core-plugins directory and a
length-prefixed HEVC Main 10 PQ 720p60 fixture with 300 frames. The fixture
has eight equally wide neutral patches across the middle, and a moving
highlight in the last 100 rows. Keep the Cocoa window visible for this test.
"""
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

assert __debug__ and sys.platform == "darwin"
player, plugins, clip = (Path(p).resolve(strict=True) for p in sys.argv[1:])
steps = (0, 1, 10, 50, 100, 203, 400, 1000)
diagnostic = re.compile(
    r"frame=(\d+) presented=(\d+) path=(\w+) pq=1 overlay=(\d) "
    r"headroom=([\d.]+) potential=[\d.]+ linearR=([\d.,]+)"
)


def playback(case):
    bench = case.startswith("vt-")
    case = case.removeprefix("vt-")
    direct = bench and case in ("shared", "hud")
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        binary = shutil.copy2(player, root)
        (root / "portable.dat").touch()
        if case != "plain":
            shutil.copytree(plugins, root / "core-plugins")
        env = dict(os.environ, HOME=tmp, XDG_DATA_HOME=tmp, XDG_CONFIG_HOME=tmp,
                   SDL_VIDEODRIVER="cocoa", STREAMING_CORE_SANDBOX="on",
                   STREAMING_METAL_DIAGNOSTICS="1", STREAMING_VT_STATS="1")
        env.pop("STREAMING_DISABLE_VT_METAL", None)
        env.pop("STREAMING_DISABLE_IOSURFACE", None)
        env.pop("STREAMING_DRAW_GPU", None)
        if case in ("shared", "disabled", "hud", "legacy"):
            env["STREAMING_DRAW_GPU"] = "core.video-draw.xanderfrangos.scaler=hardware"
        if case == "disabled":
            env["STREAMING_DISABLE_IOSURFACE"] = "1"
        if case == "legacy":
            env["STREAMING_DISABLE_VT_METAL"] = "1"
        args = [binary, "video-fixture", clip, "--mode=1280x720x60",
                "--decoder=hardware", "--profile=hevc10-hdr", "--managed-plugins"]
        if bench:
            args += ["--benchmark-seconds=4"]
        if case == "hud":
            args += ["--stats", "--overlay"]
        # The caller may supply a foreground helper for remote GUI sessions.
        with subprocess.Popen(args, cwd=root, env=env, stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT, text=True) as proc:
            try:
                if helper := os.getenv("STREAMING_TEST_ACTIVATE"):
                    import time
                    time.sleep(0.5)
                    subprocess.run([helper, str(proc.pid)], timeout=4, check=True)
                output, _ = proc.communicate(timeout=30)
            finally:
                if proc.poll() is None:
                    proc.kill()
        print("vt-" + case if bench else case, output, flush=True)
        assert proc.returncode == 0
        assert "acquired 300, released 300" in output
        assert "decoded 300, submitted 300" in output
        if not bench:
            assert "submitted luma changes: 299" in output
        if direct:
            assert "retained=300 downloaded=0" in output
            assert "Metal private GPU input 1280x720 P010" in output
            assert "scaler effects=240" in output
        else:
            assert "retained=0 downloaded=300" in output
            assert "Metal private GPU input" not in output
        if case != "plain":
            assert "signed App Sandbox media package" in output
        shared = case in ("shared", "hud", "legacy")
        assert ("private IOSurface" in output) == shared
        rows = diagnostic.findall(output)
        assert len(rows) == 5
        assert any(int(row[1]) >= 120 and float(row[4]) > 1 for row in rows), (
            "No visible EDR playback. Check display headroom and window occlusion.")
        for _, _, route, overlay, _, values in rows:
            assert route == ("Metal" if direct else "IOSurface" if shared else "planes")
            assert int(overlay) == int(case == "hud")
            samples = [float(v) * 100 for v in values.split(",")]
            assert len(samples) == len(steps)
            for sample, nits in zip(samples, steps):
                assert abs(sample - nits) <= max(0.05, nits * 0.02), (sample, nits)
        if bench:
            return
        return re.search(r"canonical planar SHA-256: ([0-9a-f]{64})", output)[1]


digests = {playback(case) for case in ("plain", "shared", "hud", "disabled", "unapproved")}
assert len(digests) == 1
print("PASS hardware decode, displayed EDR, PQ levels, shared output, HUD and grant fallback")
for test in ("shared", "hud", "legacy", "disabled", "unapproved"):
    playback("vt-" + test)
print("PASS VideoToolbox GPU inputs, PQ presentation, HUD and CPU fallbacks")
