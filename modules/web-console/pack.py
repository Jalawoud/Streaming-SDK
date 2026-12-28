"""Pack one completed Vite console build for the host.management.console module."""
import argparse
from pathlib import Path
import re
import struct


def pack(dist):
    data = bytearray(b"WEB01\n")
    files = set()
    if not dist.is_dir() or dist.is_symlink():
        raise ValueError("expected a web build directory")
    for path in sorted(dist.rglob("*"), key=lambda p: p.as_posix()):
        if path.is_symlink():
            raise ValueError("web assets cannot be symlinks")
        if path.is_dir():
            continue
        name = path.relative_to(dist).as_posix()
        if not path.is_file() or not all(
            re.fullmatch(r"[-_a-zA-Z0-9][-_.a-zA-Z0-9]*", part)
            for part in name.split("/")
        ):
            raise ValueError(f"unsupported web asset {name}")
        size = path.stat().st_size
        if (len(files) >= 4096 or len(name) > 512 or not size
                or len(data) + 6 + len(name) + size > 32 << 20):
            raise ValueError("invalid web asset size or count")
        content = path.read_bytes()
        if size != len(content):
            raise ValueError("web build changed during packaging")
        data.extend(struct.pack("<HI", len(name), size))
        data.extend(name.encode("ascii"))
        data.extend(content)
        files.add(name)
        if name == "index.html":
            html = content.decode("utf-8")
    if "index.html" not in files or not re.search(r'src="/[^"]+\.js"', html):
        raise ValueError("expected a built index.html with an entry script")
    for reference in re.findall(r'(?:src|href)="/([^"]*)"', html):
        if reference not in files:
            raise ValueError(f"missing web entry asset {reference}")
    return data


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dist", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    if args.output.resolve().is_relative_to(args.dist.resolve()):
        parser.error("place the archive outside the web assets")
    args.output.write_bytes(pack(args.dist))
