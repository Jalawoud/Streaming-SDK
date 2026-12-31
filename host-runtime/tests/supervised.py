"""Check boot listener shutdown, desktop handoff and state isolation on loopback."""
from http.client import HTTPConnection
from pathlib import Path
import os
import re
import socket
import subprocess
import sys
import tempfile
import time
import xml.etree.ElementTree as ET


def run(binary, root, port, background):
    env = dict(PATH=os.environ["PATH"], HOME=str(root), XDG_STATE_HOME=str(root),
               STREAMING_WEB_DIR=str(root))
    options = ["--discovery-only" if background is True else "--supervised"]
    if background == "plasma":
        options += ["--greeter-client", "ab" * 32, "--console-handoff"]
        env["STREAMING_PLASMA_LOGIN"] = "44." + "aa" * 16
    if background == "greeter":
        options += ["--greeter-client", "ab" * 32, "--desktop-source", "x11"]
    with (root / "log").open("wb") as log, subprocess.Popen(
            [binary, "serve", root / "host.db", *options, "--init-port", str(port)],
            env=env, stdin=subprocess.PIPE, stderr=log) as child:
        try:
            deadline = time.monotonic() + 25
            while child.poll() is None and time.monotonic() < deadline:
                text = (root / "log").read_text()
                match = re.search(r"Moonlight HTTP 127\.0\.0\.1:(\d+) and HTTPS", text)
                if match:
                    break
                time.sleep(0.05)
            else:
                raise RuntimeError((root / "log").read_text()[-1024:])
            actual = int(match[1])
            assert actual == port
            connection = HTTPConnection("127.0.0.1", actual, timeout=5)
            try:
                connection.request("GET", "/serverinfo")
                identity = ET.fromstring(connection.getresponse().read()).findtext("uniqueid")
                assert identity
                if background:
                    for route in ("/applist", "/launch?appid=1", "/pair", "/unpair"):
                        connection.request("GET", route)
                        denied = connection.getresponse()
                        body = denied.read()
                        assert denied.status == 403 or b'status_code="403"' in body, body[:120]
            finally:
                connection.close()
            for offset in (1, 21):
                with socket.socket() as probe:
                    assert (probe.connect_ex(("127.0.0.1", actual + offset)) != 0) == (background is True or (background in ("plasma", "greeter") and offset == 1)), (offset, background, text[-512:])
            if background == "plasma":
                # No authenticated PLAY. The lifetime pipe stays open, but
                # a desktop transition must release all listeners immediately.
                child.stdin.write(b"P")
                child.stdin.flush()
            else:
                child.stdin.close()
            assert child.wait(timeout=15) == 0
            return identity
        finally:
            if child.poll() is None:
                child.kill()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        (root / "index.html").write_text("fixture")
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        identities = [run(sys.argv[1], root, port, mode) for mode in (True, "greeter", "plasma", False, True)]
        assert len(set(identities)) == 1
        print("Boot, desktop and logout listeners reused one identity and released all ports")
