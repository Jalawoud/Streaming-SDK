"""Exercise fresh identity, immediate shutdown and restart on Linux loopback."""
import argparse
from http.client import HTTPConnection
import os
from pathlib import Path
import re
import socket
import subprocess
import tempfile
import time
import xml.etree.ElementTree as ET


def launch(binary, root, port, expected):
    # No inherited module configuration, launcher variables or user data.
    env = dict(PATH=os.environ["PATH"], HOME=str(root), XDG_STATE_HOME=str(root),
               STREAMING_WEB_DIR=str(root))
    args = [binary, "serve", root / "host.db", "--init-port", str(port)]
    log = root / "startup.log"
    with log.open("wb") as diagnostics, subprocess.Popen(
            args, env=env, cwd=root, stderr=diagnostics) as service:
        try:
            deadline = time.monotonic() + 15
            while service.poll() is None and time.monotonic() < deadline:
                # A busy base port may have triggered fallback. Contact only
                # the listener that this process just announced.
                match = re.search(rb"Moonlight HTTP 127\.0\.0\.1:(\d+) and HTTPS", log.read_bytes())
                if match:
                    break
                time.sleep(0.025)
            else:
                raise RuntimeError("host did not announce a loopback listener")
            connection = HTTPConnection("127.0.0.1", int(match[1]), timeout=5)
            try:
                connection.request("GET", "/serverinfo")
                response = connection.getresponse()
                info = ET.fromstring(response.read())
                if response.status != 200 or info.findtext("hostname") != expected:
                    raise RuntimeError("unexpected discovery response or application name")
                return info.findtext("uniqueid")
            finally:
                connection.close()
        finally:
            # Codec discovery may still be in progress at this point.
            if service.poll() is None:
                service.terminate()
            try:
                status = service.wait(timeout=12)
            except subprocess.TimeoutExpired:
                service.kill()
                raise
            if status:
                raise RuntimeError(f"host exited with status {status}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("name")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        (root / "index.html").write_text("<title>Host fixture</title>")
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        identity = launch(binary, root, port, args.name)
        if not identity or launch(binary, root, port, args.name) != identity:
            raise RuntimeError("host identity changed across restart")
    print(f"{args.name} retained its identity and stopped cleanly after both launches")


if __name__ == "__main__":
    main()
