"""Transport and Linux handoff for the shared SDK installer selector."""
from dataclasses import dataclass
import http.client
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
from urllib.parse import urlsplit
import zipfile

CHANNELS = ("Stable", "Pre-Release")
PAGE_LIMIT = 8 << 20


@dataclass(frozen=True)
class Offer:
    version: str
    channel: str
    size: int
    url: str
    page: bytes


def initial(info, installed):
    saved = (installed or {}).get("channel")
    if saved in CHANNELS:
        return saved
    return "Pre-Release" if info.get("prerelease") else "Stable"


def bundled(info, channel):
    if channel == "Stable" and info.get("prerelease"):
        raise ValueError("This bundle is a beta. Choose Pre-Release to use it or check online for Stable.")


def check_stop(stop):
    if stop and stop.is_set():
        raise InterruptedError("Check cancelled.")


def fetch(url, sink, limit, stop, progress=None):
    """Only asset downloads may follow redirects to GitHub's release CDN."""
    asset = progress is not None
    host = "github.com" if asset else "api.github.com"
    deadline = time.monotonic() + (600 if asset else 30)
    for _ in range(3):
        check_stop(stop)
        loc = urlsplit(url)
        if loc.scheme != "https" or loc.netloc not in (host, host + ":443") or loc.fragment:
            raise ValueError("Unexpected release address.")
        conn = http.client.HTTPSConnection(host, timeout=15)
        try:
            path = loc.path + ("?" + loc.query if loc.query else "")
            conn.request("GET", path, headers={"User-Agent": "Nonary-Linux-Setup"})
            response = conn.getresponse()
            if response.status in (301, 302, 303, 307, 308) and asset:
                url = response.getheader("Location") or ""
                host = "release-assets.githubusercontent.com"
                continue
            if response.status != 200:
                raise OSError(f"Release server returned HTTP {response.status}.")
            if response.length is not None and response.length > limit:
                raise ValueError("Release download is too large.")
            total = 0
            percent = -1
            while True:
                check_stop(stop)
                if time.monotonic() > deadline:
                    raise TimeoutError("Release download timed out.")
                block = response.read1(min(65536, limit-total+1))
                if not block:
                    break
                total += len(block)
                if total > limit:
                    raise ValueError("Release download is too large.")
                sink.write(block)
                if asset and 100 * total // limit > percent:
                    percent = 100 * total // limit
                    progress(total / limit)
            if response.length or (asset and total != limit):
                raise ValueError("Incomplete release download.")
            return
        finally:
            conn.close()
    raise ValueError("Too many release redirects.")


class Discovery:
    def __init__(self, setup, channel, stop=None):
        if setup.product not in ("Tsuki", "Amaterasu") or channel not in CHANNELS:
            raise ValueError("Unknown product or release channel.")
        if os.geteuid() == 0:
            raise ValueError("Run setup as your desktop user, without sudo.")
        self.setup, self.channel, self.stop = setup, channel, stop
        cache = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache")
        if not cache.is_absolute():
            raise ValueError("XDG_CACHE_HOME must be absolute.")
        cache.mkdir(parents=True, exist_ok=True)
        self.temp = tempfile.TemporaryDirectory(prefix="nonary-setup-", dir=cache)
        self.root = Path(self.temp.name)
        self.helper = self.root / "selector"
        self.args = [self.helper, setup.product, setup.info["version"], channel]
        if getattr(setup, "runtime", None):
            lib = setup.runtime / "lib"
            self.args[:0] = [lib / "ld-linux-x86-64.so.2", "--inhibit-cache", "--library-path", lib]

    def close(self):
        self.temp.cleanup()

    def find(self):
        with zipfile.ZipFile(self.setup.source) as archive:
            self.helper.write_bytes(archive.read("selector"))
        self.helper.chmod(0o700)
        for number in range(1, 11):
            dest = io.BytesIO()
            fetch(f"https://api.github.com/repos/Nonary/{self.setup.product}/releases"
                  f"?per_page=100&page={number}", dest, PAGE_LIMIT, self.stop)
            check_stop(self.stop)
            page = dest.getvalue()
            result = subprocess.run(self.args, input=page, stdout=subprocess.PIPE, timeout=20)
            if result.returncode:
                raise ValueError("Could not validate the release list.")
            count, *fields = result.stdout.decode("ascii").splitlines()
            if fields:
                version, channel, size, url = fields
                return Offer(version, channel, int(size), url, page)
            if int(count) < 100:
                return None
        raise ValueError("The release history is too long to confirm this channel.")

    def download(self, offer, progress):
        path = self.root / (self.setup.product + "Setup.run")
        with path.open("xb") as out:
            fetch(offer.url, out, offer.size, self.stop,
                  lambda value: progress(value, f"Downloading {self.setup.product} {offer.version}…"))
        check_stop(self.stop)
        progress(1, "Verifying the installer…")
        result = subprocess.run([*self.args, path], input=offer.page, timeout=60)
        if result.returncode:
            raise ValueError("The installer did not match the published size and SHA-256.")
        with path.open("rb") as src:
            header = src.read(20)
            if header[:6] != b"\x7fELF\x02\x01" or header[18:] != b"\x3e\x00":
                raise ValueError("Expected a Linux installer.")
        with zipfile.ZipFile(path) as archive:
            if archive.namelist().count("setup.json") != 1 or archive.getinfo("setup.json").file_size > 8 << 20:
                raise ValueError("Invalid installer metadata.")
            info = json.loads(archive.read("setup.json"))
        if (info.get("target") != "linux-x64" or info.get("product") != self.setup.product
                or info.get("version") != offer.version or info.get("preview") is not False
                or info.get("prerelease") is not (offer.channel == "Pre-Release")):
            raise ValueError("The installer identity does not match the published release.")
        check_stop(self.stop)
        path.chmod(0o700)
        self.verified = path.stat()
        return path

    def launch(self, path, options):
        check_stop(self.stop)
        current = path.lstat()
        if not os.path.samestat(current, self.verified) or current.st_ctime_ns != self.verified.st_ctime_ns:
            raise ValueError("The verified installer changed before launch.")
        # Re-enter at the options screen. The child must not check again.
        return subprocess.Popen([path, "--bundled", "--channel", self.channel, *options],
                                cwd=self.root)
