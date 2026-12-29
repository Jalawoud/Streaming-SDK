"""Run an installed backend's separate media and peer workers without a network.

Build only the SDK's own fixtures in a disposable portable profile. The test
review and approvals below are for these synthetic fixtures only. Never feed
a third-party inspection result directly back as a real approval.
"""
import argparse
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import tempfile
import threading

SDK = Path(__file__).resolve().parents[2]
media = runpy.run_path(str(SDK / "runtime/tests/test-isolated-providers.py"))
groups = runpy.run_path(str(SDK / "scripts/test-plugin-groups.py"))
pin, write = groups["pin"], groups["write"]
STREAM = ["demo:7", "room", "--channels=300"]
BINDING = "session-hooks.double.json"
APPROVED = "core.session-hooks.double: dedicated control peer approved"
UNAVAILABLE = "core.session-hooks.double: dedicated control peer unavailable"
COMPLETE = "dedicated control peer: 3 accepted, 0 denied"


def run(root, player, worker):
    examples = SDK / "client/examples/peers"
    plugins = root / "core-plugins"
    plugins.mkdir()
    exe = shutil.copy2(player, root)
    (root / "portable.dat").touch()
    home = root / "home"
    home.mkdir()
    env = os.environ.copy()
    env.pop("STREAMING_CORE_SANDBOX", None)
    for key in ("HOME", "USERPROFILE", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME",
                "XDG_CACHE_HOME", "APPDATA", "LOCALAPPDATA"):
        env[key] = str(home)
    env.update(SDL_AUDIODRIVER="dummy", SDL_VIDEODRIVER="dummy")
    if os.name == "nt":
        for name in ("SDL2.dll", "SDL3.dll", "libiconv-2.dll"):
            if (player.parent / name).is_file():
                shutil.copy2(player.parent / name, root)
        for key, folder in (("APPDATA", "Roaming"), ("LOCALAPPDATA", "Local")):
            dest = home / "AppData" / folder
            dest.mkdir(parents=True)
            env[key] = str(dest)
        env["PATH"] = str(player.parent) + os.pathsep + env.get("PATH", "")

    media["install"](plugins, "isolated_stream.c", "exchange",
                     ["host-provider", "session-provider", "audio-output", "data-output"],
                     "-DSTREAMING_CONTROL_FIXTURE")
    binding = json.loads((examples / BINDING).read_text())
    hook = media["build"](plugins, examples / "double.c", binding["id"])
    write(plugins / BINDING, binding)
    digest = pin(hook)["sha256"]
    cc = os.environ.get("CC", "gcc" if os.name == "nt" else "cc")
    meter = groups["package"](root, "meter", groups["build"](root, cc, "meter"))
    meter["entries"] = ["double"]
    port = {"id": binding["id"], "contract": binding["contract"], "release": binding["version"],
            "image_sha256": digest, "interface": "example.meter", "major": 1,
            "min_minor": 1, "method": "double"}
    adapter = pin(Path(shutil.copy2(worker, root)))
    review = {"version": 1, "name": "media-test", "adapter": adapter,
              "installations": [meter], "message_ports": [port]}
    path = root / "review.json"

    def invoke(args, fail=False, native=False):
        p = subprocess.run([exe, *args], cwd=root, capture_output=True, encoding="utf-8",
                           env=dict(env, STREAMING_CORE_SANDBOX="off") if native else env,
                           timeout=45)
        assert (p.returncode > 0 if fail else p.returncode == 0), p
        if not native:
            assert "native core plugins have full client access" not in p.stderr, p
        if not fail and "stream" in args:
            assert ("independent SDK User media worker" in p.stderr) != native, p
            assert "opened core.session-provider.exchange" in p.stderr, p
            assert "exchange failed" not in p.stderr, p
        return p

    def inspect():
        write(path, review)
        result = json.loads(invoke(["plugins", "peers-v1", "inspect", path]).stdout)
        assert result["message_ports"] == [port] and result["adapter"] == adapter, result
        assert len(result["processes"]) == 1, result
        return result["receipt"]

    def stream(receipt):
        return ["plugins", "peers-v1", "stream", path, receipt, *STREAM]

    for native in (True, False):
        p = invoke(["stream", *STREAM], native=native)
        assert UNAVAILABLE in p.stderr and COMPLETE not in p.stderr, p
    print("PASS hook alone, same native and isolated image", digest)
    receipt = inspect()
    p = invoke(stream("0" * 64), fail=True)
    assert "approval does not match" in p.stderr, p
    p = invoke(stream(receipt), fail=True, native=True)
    assert "require isolated core providers" in p.stderr, p
    print("PASS denied stale receipt and explicit native mode")
    p = invoke(stream(receipt))
    assert APPROVED in p.stderr and COMPLETE in p.stderr, p
    print("PASS 21 -> 42 -> 84 -> 168 across isolated session hook and approved meter",
          meter["image"]["sha256"])

    for key, wrong in (("image_sha256", "0" * 64), ("release", "2.0.0")):
        original = port[key]
        port[key] = wrong
        p = invoke(stream(inspect()))
        assert UNAVAILABLE in p.stderr and COMPLETE not in p.stderr, p
        port[key] = original
    receipt = inspect()
    for patch in ({"method": "read"}, {"min_minor": 2}):
        write(plugins / BINDING, dict(binding, controlPeer=dict(binding["controlPeer"], **patch)))
        p = invoke(stream(receipt))
        assert UNAVAILABLE in p.stderr and COMPLETE not in p.stderr, p
    print("PASS denied different image, release, method and incompatible minor")

    # Slow the approved listener so the main test thread can invalidate the
    # review after startup. No untrusted output triggers a new approval.
    write(plugins / BINDING, dict(binding, controlPeer=dict(binding["controlPeer"], poll_ms=250)))
    ready = threading.Event()
    lines = []
    with subprocess.Popen([exe, *stream(receipt)], cwd=root, env=env, stdout=subprocess.DEVNULL,
                          stderr=subprocess.PIPE, encoding="utf-8") as session:
        def listen():
            for line in session.stderr:
                lines.append(line)
                if APPROVED in line:
                    ready.set()
        reader = threading.Thread(target=listen)
        reader.start()
        try:
            assert ready.wait(20), lines
            write(path, dict(review, name="withdrawn"))
            assert session.wait(timeout=20) == 0, lines
        finally:
            if session.poll() is None:
                session.kill()
            reader.join(timeout=5)
    log = "".join(lines)
    count = re.search(r"dedicated control peer: (\d+) accepted, (\d+) denied", log)
    assert count and int(count[1]) <= 1 and int(count[2]) >= 1, log
    print("PASS a changed approval stops subsequent operations", count[0])

    write(plugins / BINDING, binding)
    p = invoke(stream(inspect()))
    assert APPROVED in p.stderr and COMPLETE in p.stderr, p
    (plugins / BINDING).rename(plugins / "disabled-hook")
    p = invoke(stream(receipt))
    assert APPROVED not in p.stderr and COMPLETE not in p.stderr, p
    assert pin(hook)["sha256"] == digest
    print("PASS fresh stream rebinds, removed hook cannot borrow a port")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("player", type=Path)
    parser.add_argument("peer_worker", type=Path)
    parser.add_argument("--work-parent", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(dir=args.work_parent) as tmp:
        run(Path(tmp).resolve(), args.player.resolve(), args.peer_worker.resolve())
