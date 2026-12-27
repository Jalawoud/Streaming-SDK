"""Test signed updates against an isolated Linux host, its broker and the actual HTTPS listener."""
import argparse
from contextlib import contextmanager
import hashlib
import http.client
import json
import os
from pathlib import Path
import ssl
import subprocess
import sys
import time


def isolate():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("broker", type=Path)
    parser.add_argument("host", type=Path)
    parser.add_argument("--dist", type=Path, help="also publish and compare a built web/dist")
    args = parser.parse_args()
    build = ["--ro-bind", args.dist.resolve(), "/dist"] if args.dist else []
    here = Path(__file__).resolve()
    # Same private state, PID and network isolation as the host portable tests.
    os.execvp("bwrap", [
        "bwrap", "--unshare-all", "--die-with-parent", "--uid", "0", "--gid", "0",
        "--ro-bind", "/usr", "/usr", "--symlink", "usr/bin", "/bin",
        "--symlink", "usr/lib", "/lib", "--symlink", "usr/lib64", "/lib64",
        "--dev", "/dev", "--proc", "/proc", "--dir", "/var/lib", "--dir", "/run",
        "--perms", "01777", "--dir", "/tmp", "--dir", "/web",
        "--ro-bind", args.broker.resolve(), "/broker", "--ro-bind", args.host.resolve(), "/core",
        "--ro-bind", here, "/test.py", "--ro-bind", here.parent / "pack.py", "/pack.py",
        "--ro-bind", here.parents[1] / "publish.py", "/publish.py", "--chdir", "/",
        *build, "--clearenv", "--setenv", "PATH", "/usr/bin", "--setenv", "HOME", "/tmp",
        "--setenv", "VIBESHINE_WEB_DIR", "/web", "--setenv", "STREAMING_MODULES", "/pins.json",
        "/usr/bin/python3", "-B", "/test.py",
    ])


def wait(proc, ready):
    for _ in range(400):
        if proc.poll() is not None:
            raise RuntimeError(f"{proc.args[0]} stopped early: {proc.returncode}")
        if ready():
            return
        time.sleep(.05)
    raise TimeoutError(proc.args[0])


def probing(pid):
    # The host publishes its listener before background codec probes finish.
    # As in the portable provider test, let the native runtime settle before shutdown.
    for task in Path(f"/proc/{pid}/task").glob("*/comm"):
        try:
            if task.read_text().startswith(("standard-codec", "pyrowave-offer")):
                return True
        except FileNotFoundError:
            pass
    return False


@contextmanager
def serve():
    log = Path("/tmp/host.log")
    args = ["/core", "serve", "/tmp/profile.sqlite", "--init-port", "49500"]
    with log.open("w") as out, subprocess.Popen(args, stderr=out) as proc:
        try:
            wait(proc, lambda: "Web console https://127.0.0.1:49501/" in log.read_text()
                 and not probing(proc.pid))
            # Trust only the disposable host's certificate on the private loopback network.
            address = ("127.0.0.1", 49501)
            cert = ssl.get_server_certificate(address, timeout=5)
            context = ssl.create_default_context(cadata=cert)
            context.check_hostname = False

            def get(path, status=200):
                conn = http.client.HTTPSConnection(*address, context=context, timeout=5)
                try:
                    conn.request("GET", path)
                    response = conn.getresponse()
                    assert response.status == status, (path, response.status)
                    return response.read()
                finally:
                    conn.close()

            yield get
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=20)
                except subprocess.TimeoutExpired:
                    proc.kill()
            if proc.returncode != 0:
                print(log.read_text(), file=sys.stderr)
    assert proc.returncode == 0


def exercise():
    from pack import pack
    from publish import publish

    key = Path("/tmp/publisher.pem")
    subprocess.run(["openssl", "genpkey", "-algorithm", "Ed25519", "-out", key], check=True)
    der = subprocess.check_output(["openssl", "pkey", "-in", key, "-pubout", "-outform", "der"])
    name = "host.ui"
    feed = Path("/tmp/repository")
    Path("/pins.json").write_text(json.dumps({name: {"key": der[-32:].hex(), "repository": str(feed)}}))
    Path("/web/index.html").write_bytes(b"bundled")
    Path("/web/original.js").write_bytes(b"original")
    dist = Path("/tmp/dist")
    (dist / "assets").mkdir(parents=True)
    (dist / "index.html").write_text('<script src="/assets/ui.js"></script>')
    archive = Path("/tmp/ui.web")

    def command(action, ok=True):
        p = subprocess.run(["/core", "modules", action, name], capture_output=True, timeout=15)
        assert p.returncode >= 0 and (p.returncode == 0) == ok, (action, p.stdout, p.stderr)
        return p.stdout

    def offer(version, contract="web-console/1", truncate=False):
        (dist / "assets/ui.js").write_text(version)
        blob = pack(dist)
        if truncate:
            blob.pop()
        archive.write_bytes(blob)
        publish(feed, key, archive, name, contract, "any", version)
        return hashlib.sha256(blob).hexdigest()

    assert b"host.ui\tweb-console/1\tany\t0.1.0" in subprocess.check_output(["/core", "modules", "list"])
    offer("0.1.1")
    assert b"available" in command("check")
    with serve() as get:
        assert get("/") == b"bundled"
        command("update")
        assert get("/") == b"bundled"
    with serve() as get:
        assert get("/settings") == (dist / "index.html").read_bytes()
        assert get("/assets/ui.js") == b"0.1.1"
        get("/original.js", 404)
        assert not json.loads(get("/api/auth/status"))["authenticated"]
        offer("0.1.2", "web-console/2")
        command("update", False)
        offer("0.1.2", truncate=True)
        command("update", False)
        assert b"0.1.1" in command("status")
        digest = offer("0.1.2")
        command("update")
        assert get("/assets/ui.js") == b"0.1.1"
    with serve() as get:
        assert get("/assets/ui.js") == b"0.1.2"
        path, = Path("/pins.installed/host.ui/any").glob(digest + ".*")
        path.write_bytes(b"corrupt")
        assert get("/assets/ui.js") == b"0.1.2"
    with serve() as get:
        assert get("/") == b"bundled"
    command("rollback")
    with serve() as get:
        assert get("/assets/ui.js") == b"0.1.1"
    command("rollback")
    with serve() as get:
        assert get("/") == b"bundled"
    build = Path("/dist")
    if build.is_dir():
        archive.write_bytes(pack(build))
        publish(feed, key, archive, name, "web-console/1", "any", "0.1.3")
        command("update")
        total = 0
        with serve() as get:
            for file in build.rglob("*"):
                # The web service excludes license text from the static MIME allowlist.
                if file.is_file() and file.suffix != ".txt":
                    path = "/" + file.relative_to(build).as_posix()
                    assert get(path) == file.read_bytes(), path
                    total += 1
        print(f"PASS host.ui served {total} production assets byte-for-byte")
    print("PASS host.ui signed HTTPS selection, compatibility, isolation, tamper fallback and rollback")


if __name__ == "__main__":
    if Path(__file__) != Path("/test.py"):
        isolate()
    with subprocess.Popen(["/broker", "protect-core", "0"]) as broker:
        try:
            wait(broker, Path("/run/vibeshine-protected/core.sock").is_socket)
            exercise()
        finally:
            broker.terminate()
