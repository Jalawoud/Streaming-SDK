"""Linux and macOS operator CLI, two real isolated providers, no installed profile or device."""
import hashlib
import json
import os
from pathlib import Path
import select
import shutil
import socket
import subprocess
import sys
import tempfile

sdk = Path(__file__).resolve().parents[2]
with tempfile.TemporaryDirectory() as tmp, socket.socket() as listener:
    root = Path(tmp)
    exe = shutil.copy2(Path(sys.argv[1]).resolve(), root)
    (root / "portable.dat").touch()
    plugins = root / "core-plugins"
    plugins.mkdir()
    host = "core.host-provider.connected"
    apple = sys.platform == "darwin"
    image = plugins / (host + (".media" if apple else ".so"))
    library = root / "provider.dylib" if apple else image
    subprocess.run(["cc", "-O2", "-std=c11", "-DSTREAMING_REVIEW_FIXTURE", "-Wall",
                    "-Wextra", "-Werror", "-dynamiclib" if apple else "-shared", "-fPIC", "-I", sdk / "client/include",
                    sdk / "runtime/native/tests/connected_provider.c", "-o", library], check=True)
    if apple:
        import runpy
        tools = runpy.run_path(str(sdk / "runtime/tools/package-apple-media.py"))
        worker = root / "worker"
        tools["build"](worker)
        tools["package"](worker, library, image, "-")
        second_image = plugins / "core.session-provider.connected.media"
        tools["package"](worker, library, second_image, "-")
    for role in ["host-provider", "session-provider"]:
        binding = dict(id=f"core.{role}.connected", name="Review", version="1.2.0", contract=role+"/1")
        if role == "session-provider" and not apple:
            binding["library"] = host
        (plugins / (role + ".json")).write_text(json.dumps(binding))
    listener.bind(("127.0.0.1", 0))
    listener.listen()
    listener.settimeout(4)
    ident = dict(id=host, release="1.2.0", sha256=hashlib.sha256(image.read_bytes()).hexdigest(),
                 endpoint=f"127.0.0.1:{listener.getsockname()[1]}")
    review = root / "review.json"
    command = ["probe", "reviewed-room"]
    env = dict(os.environ, HOME=tmp, XDG_CONFIG_HOME=tmp, XDG_CACHE_HOME=tmp,
               XDG_DATA_HOME=tmp, XDG_RUNTIME_DIR=tmp, SDL_AUDIODRIVER="dummy", SDL_VIDEODRIVER="dummy")
    for name in ["STREAMING_MODULES", "STREAMING_CORE_SANDBOX", "DISPLAY", "WAYLAND_DISPLAY",
                 "DBUS_SESSION_BUS_ADDRESS"]:
        env.pop(name, None)
    prefix = [exe, "plugins", "connected-v1"]

    def inspect(binding):
        review.write_text(json.dumps(dict(command=command, host=binding)))
        result = subprocess.run([*prefix, "inspect", review], cwd=root, env=env, check=True,
                                capture_output=True, timeout=8)
        inspected = json.loads(result.stdout.splitlines()[-1])
        assert inspected["selection_checked"] and not select.select([listener], [], [], .05)[0]
        return inspected["receipt"]

    def deny(label, argv, environment=env):
        result = subprocess.run(argv, env=environment, cwd=root, capture_output=True, timeout=8)
        assert result.returncode and not select.select([listener], [], [], .05)[0], (label, result)
        print("DENY", label, result.stderr.splitlines()[-1][:180])

    def run(receipt):
        return [*prefix, "run", review, receipt, *command]

    deny("ordinary callback", [exe, *command])
    for label, binding in (("wrong image", dict(ident, sha256="00"*32)),
                           ("wrong release", dict(ident, release="2.0.0")),
                           ("wrong role", dict(ident, id=host+"-other"))):
        review.write_text(json.dumps(dict(command=command, host=binding)))
        deny(label, [*prefix, "inspect", review])
    receipt = inspect(ident)
    original = image.read_bytes()
    image.write_bytes(original + b"updated")
    deny("updated after inspection", run(receipt))
    image.write_bytes(original)
    deny("no permission", run("0"*64))
    deny("target changed", [*run(receipt)[:-1], "other"])
    deny("operation changed", [*run(receipt)[:-2], "list-apps", command[1]])
    deny("not isolated", run(receipt), dict(env, STREAMING_CORE_SANDBOX="off"))
    review.write_text(review.read_text()+"\n")
    deny("review changed", run(receipt))
    for revoke in (False, True, False):
        receipt = inspect(ident)
        with subprocess.Popen(run(receipt), cwd=root, env=env, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE) as process:
            if not select.select([listener], [], [], 5)[0]:
                raise AssertionError(process.communicate(timeout=4))
            with listener.accept()[0] as peer:
                peer.settimeout(4)
                assert peer.recv(1) == b"P"
                if revoke:
                    review.unlink()
                out, err = process.communicate(timeout=5)
                assert b"independent SDK User media worker" in err, err
                assert (process.returncode != 0) == revoke, (out, err)
                assert (b"approved" in out) != revoke, (out, err)
                assert peer.recv(1) == (b"" if revoke else b"Q")
                print("PASS", "revoke during callback" if revoke else "exact approved worker IPC", process.returncode)

    for op, code in [("list-apps", b"L"), ("resume-status", b"R")]:
        command = [op,"reviewed-room"]
        result = subprocess.run(run(inspect(ident)), cwd=root, env=env,
                                timeout=8, check=True, capture_output=True)
        with listener.accept()[0] as peer:
            assert peer.recv(1) == code and result.stdout == op.encode(), result
            print("PASS", op, "exact peer command")

    # Exercise the production stream command with two independent grants.
    # No devices are needed for the session lifecycle and bounded echo.
    command = ["stream", "reviewed-room", "reviewed-app"]
    data = bytes((i*7) % 256 for i in range(65535))
    with socket.socket() as sessions:
        sessions.bind(("127.0.0.1", 0))
        sessions.listen()
        sessions.settimeout(4)
        second = dict(ident, id="core.session-provider.connected",
                      endpoint=f"127.0.0.1:{sessions.getsockname()[1]}")

        if apple:
            second["sha256"] = hashlib.sha256(second_image.read_bytes()).hexdigest()

        def stream_review(session):
            review.write_text(json.dumps(dict(command=command, host=ident, session=session)))

        stream_review(None)
        deny("stream without session approval", [*prefix, "inspect", review])
        stream_review(dict(second, sha256="00"*32))
        deny("session image does not match", [*prefix, "inspect", review])
        stream_review(second)
        shown = subprocess.run([*prefix, "inspect", review], cwd=root, env=env, check=True,
                               capture_output=True, timeout=8)
        receipt = json.loads(shown.stdout.splitlines()[-1])["receipt"]
        deny("different app", [*run(receipt)[:-1], "other"])
        assert not select.select([sessions], [], [], .05)[0]
        with subprocess.Popen(run(receipt), cwd=root, env=env, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE) as process:
            if not select.select([listener], [], [], 5)[0]:
                raise AssertionError(process.communicate(timeout=4))
            with listener.accept()[0] as first:
                first.settimeout(3)
                first.sendall(b"H")
                assert first.recv(1) == b"A"
            if not select.select([sessions], [], [], 5)[0]:
                raise AssertionError(process.communicate(timeout=4))
            with sessions.accept()[0] as transport:
                transport.settimeout(4)
                transport.sendall(b"R"+data)
                assert transport.recv(1) == b"N"
                out, err = process.communicate(timeout=8)
                assert process.returncode == 0, (out,err)
                assert transport.makefile("rb").read() == b"S" + data + b"T", err
                print(err.decode().strip())
                assert b"authorize approved one connected TCP peer" in err, err
                assert b"negotiate approved one connected TCP peer" in err, err
                assert err.count(b"independent SDK User media worker") >= 2, err
                assert not select.select([listener, sessions], [], [], .1)[0]
                print("PASS separate authorization and negotiation over private IPC, start, 65535-byte echo, stop")
