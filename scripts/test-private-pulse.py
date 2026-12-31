"""Run the signed PCM-to-Opus test on a device-free private PipeWire server."""
import argparse
import os
from pathlib import Path
import subprocess
import tempfile
import time


SERVER = """
set -eu
mkdir -p "$HOME/.config" "$HOME/.local/state"
pipewire & pw=$!
wireplumber & wm=$!
pipewire-pulse & pulse=$!
trap 'kill "$pw" "$wm" "$pulse" 2>/dev/null || true; wait' EXIT
while [ ! -e /run/test/stop ]; do sleep .1; done
"""


def check(root, test, worker):
    socket = root / "pulse/native"
    server = f"unix:{socket}"
    sink = f"streaming_sdk_private_pcm_{os.getpid()}"
    env = dict(os.environ, HOME=str(root / "home"), TMPDIR=str(root / "tmp"),
               XDG_RUNTIME_DIR=str(root), PULSE_SERVER=server,
               PULSE_CLIENTCONFIG=str(root / "client.conf"),
               VIBESHINE_TEST_SAMPLE_WORKER=str(worker),
               STREAMING_TEST_PRIVATE_PULSE_SINK=sink,
               STREAMING_SDK_REQUIRE_BWRAP="1")
    for key in ("DISPLAY", "WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS"):
        env.pop(key, None)
    pactl = ["pactl", "-s", server]
    deadline = time.monotonic() + 10
    while not socket.is_socket() or subprocess.run(
        pactl + ["info"], env=env, capture_output=True, timeout=2
    ).returncode:
        if time.monotonic() >= deadline:
            raise RuntimeError("Private PipeWire server did not start")
        time.sleep(.05)
    module = subprocess.check_output(
        pactl + ["load-module", "module-null-sink", f"sink_name={sink}",
                 "rate=48000", "channels=2"], text=True, env=env, timeout=5
    ).strip()
    try:
        case = "private_pulse::signed_filter_survives_opus_and_retires_during_capture"
        result = subprocess.run([test, "--ignored", "--test-threads=1", "--nocapture", case],
                                env=env, text=True, stdout=subprocess.PIPE, timeout=45)
        print(result.stdout, end="")
        result.check_returncode()
        if "test result: ok. 1 passed" not in result.stdout:
            raise RuntimeError("Missing signed PCM test")
        if any((root / "tmp").iterdir()):
            raise RuntimeError("The worker left temporary files behind")
    finally:
        subprocess.run(pactl + ["unload-module", module], env=env, check=True, timeout=5)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("core_test", type=Path)
    parser.add_argument("sample_worker", type=Path)
    args = parser.parse_args()
    test, worker = (p.resolve(strict=True) for p in (args.core_test, args.sample_worker))
    if os.geteuid() == 0:
        parser.error("Use an ordinary account")
    with tempfile.TemporaryDirectory(dir="/dev/shm", prefix="streaming-audio.") as directory:
        root = Path(directory)
        (root / "tmp").mkdir()
        (root / "home").mkdir()
        (root / "client.conf").write_text("autospawn = no\n")
        # No real /dev, runtime directory, desktop bus or network in this namespace.
        command = [
            "bwrap", "--unshare-all", "--die-with-parent", "--new-session",
            "--dev", "/dev", "--proc", "/proc", "--ro-bind", "/usr", "/usr",
            "--symlink", "usr/bin", "/bin", "--symlink", "usr/lib", "/lib",
            "--symlink", "usr/lib64" if Path("/usr/lib64").exists() else "usr/lib", "/lib64",
        ]
        for name in ("/etc/ld.so.cache", "/etc/passwd", "/etc/group", "/etc/machine-id"):
            command += ["--ro-bind-try", name, name]
        command += [
            "--tmpfs", "/tmp", "--tmpfs", "/run", "--dir", "/home/lab",
            "--bind", directory, "/run/test", "--clearenv", "--setenv", "PATH", "/usr/bin",
            "--setenv", "HOME", "/home/lab", "--setenv", "XDG_RUNTIME_DIR", "/run/test",
            "--setenv", "LANG", "C.UTF-8", "--chdir", "/home/lab",
            "dbus-run-session", "--", "bash", "-c", SERVER,
        ]
        with subprocess.Popen(command) as host:
            try:
                check(root, test, worker)
            finally:
                (root / "stop").touch()
                try:
                    host.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    host.kill()
                    raise
            if host.returncode:
                raise RuntimeError(f"Private server exited with {host.returncode}")


if __name__ == "__main__":
    main()
