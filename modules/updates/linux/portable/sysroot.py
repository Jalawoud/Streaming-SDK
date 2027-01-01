"""Prepare an unprivileged build sysroot from the pinned x86-64 package set."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
from pathlib import Path
import subprocess
import tempfile
import urllib.error
import urllib.request
import shutil

LOCK = Path(__file__).with_name("packages.sha256")


def digest(file):
    with file.open("rb") as src:
        return hashlib.file_digest(src, "sha256").hexdigest()


def unpack(row, dest, cache):
    expected, filename = row.split()
    name = filename.rsplit("-", 3)[0]
    with tempfile.TemporaryDirectory(dir=dest) as work:
        pkg = cache / filename
        if not pkg.is_file() or digest(pkg) != expected:
            pkg = Path(work) / filename
            urls = [f"https://archive.archlinux.org/packages/{name[0]}/{name}/{filename}"]
            for repo in ("core", "extra"):
                urls.append(f"https://geo.mirror.pkgbuild.com/{repo}/os/x86_64/{filename}")
                urls.append(f"https://archive.archlinux.org/repos/2026/12/23/{repo}/os/x86_64/{filename}")
            for url in urls:
                try:
                    with urllib.request.urlopen(url, timeout=45) as response, pkg.open("wb") as out:
                        shutil.copyfileobj(response, out)
                except (urllib.error.URLError, TimeoutError):
                    continue
                if digest(pkg) == expected:
                    break
            else:
                raise RuntimeError(f"Could not obtain the pinned package {filename}")
        subprocess.run(["bsdtar", "--no-same-owner", "-xf", pkg, "-C", dest,
                        "--exclude=usr/share/man", "--exclude=usr/share/doc", "usr"], check=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="new output directory")
    parser.add_argument("--cache", type=Path, default=Path("/var/cache/pacman/pkg"))
    args = parser.parse_args()
    args.directory.mkdir()
    with ThreadPoolExecutor(max_workers=6) as workers:
        for _ in workers.map(lambda row: unpack(row, args.directory, args.cache),
                             LOCK.read_text().splitlines()):
            pass
    print(args.directory.resolve() / "usr")
