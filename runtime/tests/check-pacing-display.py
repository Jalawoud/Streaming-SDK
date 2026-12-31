"""Check real provider feedback in a private Linux X11 session.

Run with a runtime test binary followed by one or more core-plugins paths
containing Timestamp Pacing. Requires the same Xvnc tools as check-live-video.
"""
import contextlib
import importlib.util
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from Xlib import Xatom


def drive(binary, root, env, server, verified):
    def prop(name, value):
        server.screen().root.change_property(
            server.intern_atom("GAMESCOPE_" + name), Xatom.CARDINAL, 32, [value]
        )

    prop("PID", os.getpid() if verified else 0)
    prop("XWAYLAND_SERVER_ID", 0)
    prop("DISPLAY_REFRESH_RATE_FEEDBACK", 100)
    prop("ALLOW_TEARING", 1)
    prop("LIMITER_FEEDBACK", 0)
    prop("VRR_FEEDBACK", 1)
    server.sync()
    env = dict(env, STREAMING_TEST_PACING_DIR=str(root), STREAMING_CORE_SANDBOX="on",
               STREAMING_TEST_GAMESCOPE=str(int(verified)),
               GAMESCOPE_WAYLAND_DISPLAY="fixture", SDL_AUDIODRIVER="dummy")
    print(root, "verified", verified, flush=True)
    command = ["timeout", "20", binary, "--ignored", "--nocapture", "--test-threads=1",
               "timestamp_pacing_observes_display_changes"]
    with subprocess.Popen(command, cwd=Path(__file__).resolve().parents[1], env=env,
                          text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.STDOUT) as running:
        seen, worker, success = [], False, False
        for line in running.stdout:
            print(line.rstrip(), flush=True)
            worker |= "independent SDK User pacing worker" in line
            success |= "test result: ok. 1 passed" in line
            change = re.search(r"SET VRR ([01])", line)
            if change:
                value = int(change.group(1))
                seen.append(value)
                prop("VRR_FEEDBACK", value)
                prop("LIMITER_FEEDBACK", int(not value))
                prop("ALLOW_TEARING", value)
                prop("DISPLAY_REFRESH_RATE_FEEDBACK", 120 if value else 90)
                server.sync()
                print(value, file=running.stdin, flush=True)
        if running.wait() or not worker or not success or seen != [1, 0, 1]:
            raise RuntimeError(f"Timing test failed for {root} with changes {seen}")


def main():
    if len(sys.argv) < 3:
        raise SystemExit("usage: check-pacing-display.py RUNTIME_TEST CORE_PLUGINS ...")
    if sys.argv[1] != "--private":
        os.execvp("bwrap", [
            "bwrap", "--bind", "/", "/", "--unshare-net", "--unshare-pid",
            "--die-with-parent", "--proc", "/proc", "--tmpfs", "/tmp", "--dev", "/dev",
            "--unsetenv", "WAYLAND_DISPLAY", "--unsetenv", "DBUS_SESSION_BUS_ADDRESS",
            "--", sys.executable, "-B", __file__, "--private", *sys.argv[1:]
        ])
    os.environ.update(STREAMING_TEST_CLIENT_ID="timing", STREAMING_TEST_CLIENT_NAME="timing")
    spec = importlib.util.spec_from_file_location("fixture", Path(__file__).with_name("check-live-video.py"))
    fixture = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(fixture)
    with tempfile.TemporaryDirectory() as tmp, contextlib.ExitStack() as stack:
        fixture.WORK = Path(tmp)
        env, server = fixture.virtual_display(stack, "timing", 272)
        for root in sys.argv[3:]:
            for verified in (True, False):
                drive(Path(sys.argv[2]).resolve(), Path(root).resolve(), env, server, verified)


if __name__ == "__main__":
    main()
