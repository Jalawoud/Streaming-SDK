"""Test final archives in a minimal native userspace, offline, without a desktop."""
import argparse
import hashlib
import json
import lzma
from pathlib import Path
import subprocess
import zipfile


def verify(source, root):
    source = source.resolve()
    with zipfile.ZipFile(source) as z:
        assert z.testzip() is None
        info = json.loads(z.read("setup.json"))
        assert info["target"] == "linux-x64" and info["portable"]
        if info["product"] == "Amaterasu" and not info["preview"]:
            # A release must boot from its signed objects, even when the host
            # system has no copies of the application's private libraries.
            files = info["files"]
            assert "host/signed/vibeshine-core/release.json" in files
            assert "runtime/lib/libfuse3.so.4" in files
            assert "runtime/lib/libnuma.so.1" in files
            assert not any(name.startswith("runtime/lib/libstreaming_") for name in files)
        wizard = []
        for line in z.read("runtime.lst").decode().splitlines():
            digest, size, path = line.split(" ", 2)
            name = "runtime/" + path
            assert info["files"][name][:2] == [int(size), digest]
            wizard.append(name)
        assert len(wizard) == len(set(wizard))
        assert "runtime/bin/bwrap" in info["files"]
        payload = sorted(info["files"].keys() - set(wizard) - {"icon.png"})
        for member, names in (("runtime.xz", wizard), ("payload.xz", payload)):
            assert z.getinfo(member).compress_type == zipfile.ZIP_STORED
            with z.open(member) as raw, lzma.open(raw) as stream:
                for name in names:
                    length, digest, _ = info["files"][name]
                    data = stream.read(length)
                    assert len(data) == length and hashlib.sha256(data).hexdigest() == digest, name
                assert not stream.read(1)
        assert hashlib.sha256(z.read("app/icon.png")).hexdigest() == info["files"]["icon.png"][1]
        assert "selector" in z.namelist()
    assert "INTERP" not in subprocess.check_output(["readelf", "-lW", source], text=True)
    if root:
        subprocess.run(["bwrap", "--unshare-net", "--unshare-pid", "--die-with-parent",
                        "--ro-bind", root.resolve(), "/", "--proc", "/proc", "--dev", "/dev",
                        "--tmpfs", "/tmp", "--tmpfs", "/home", "--dir", "/home/test",
                        "--ro-bind", source, "/tmp/setup.run", "--clearenv", "--setenv",
                        "HOME", "/home/test", "--setenv", "PATH", "/usr/bin:/bin",
                        "--chdir", "/home/test", "--", "/tmp/setup.run", "--check"], check=True)
    print(source.name, "portable package OK")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, help="unpacked distribution root with /dev, /proc, /home and /tmp")
    parser.add_argument("installers", type=Path, nargs="+")
    args = parser.parse_args()
    for item in args.installers:
        verify(item, args.root)
