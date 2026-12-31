"""Exercise client recovery over private loopback with four prebuilt SDK consumers.

Build the same consumers and DLLs as headless.py. Supply the directory containing
the ABI library, peer fixture and consumer-{c,cpp,rust} executables. On Windows
use an isolated profile with OpenSSL and its DLLs on PATH. No devices are used.
"""
import argparse
from contextlib import chdir
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory


def seal_pending(data):
    """Protect only the synthetic pending record. The SDK is its sole reader."""
    import ctypes as c
    from ctypes.wintypes import BOOL, DWORD

    assert data.startswith(b"streaming-pending-v1\n127.0.0.1:")

    class Blob(c.Structure):
        _fields_ = [("length", DWORD), ("data", c.c_void_p)]

    protect = c.WinDLL("crypt32", use_last_error=True).CryptProtectData
    protect.argtypes = [c.POINTER(Blob), c.c_wchar_p, c.POINTER(Blob),
                        c.c_void_p, c.c_void_p, DWORD, c.POINTER(Blob)]
    protect.restype = BOOL
    release = c.WinDLL("kernel32").LocalFree
    release.argtypes = [c.c_void_p]
    release.restype = c.c_void_p
    buf = c.create_string_buffer(data)
    src = Blob(len(data), c.cast(buf, c.c_void_p))
    dest = Blob()
    if not protect(c.byref(src), None, None, None, None, 1, c.byref(dest)):
        raise c.WinError(c.get_last_error())
    try:
        return c.string_at(dest.data, dest.length)
    finally:
        release(dest.data)


def run(pre, dirs):
    import headless as h
    from headless_build import EXE, FIXTURE

    for name in (h.ABI_NAME, FIXTURE):
        shutil.copyfile(pre / name, name)
        print(name, h.digest(Path(name)), flush=True)
    env = h.settings([pre, *dirs])
    commands = {}
    for key, code in [("C", "c"), ("C++", "cpp"), ("Rust", "rust")]:
        exe = Path.cwd() / ("consumer-" + code + EXE)
        shutil.copyfile(pre / exe.name, exe)
        exe.chmod(0o700)
        commands[key] = [exe]
    commands["Python"] = [sys.executable, "-B", h.SUITE / "consumer.py"]
    reference = None
    for i, (key, cmd) in enumerate(commands.items()):
        case = Path.cwd() / f"case{i}"
        case.mkdir(mode=0o700)
        report = case / "summary.tsv"
        env["STREAMING_PEER_REPORT"] = str(report)
        subprocess.run([sys.executable, "-Bu", Path(__file__).resolve(), "--case", *cmd],
                       env=env, cwd=case, timeout=55, check=True)
        rows = report.read_text().splitlines()
        if reference is None:
            reference = rows
        assert rows == reference
        for name in ("pair_host", "pair", "host_status", "library", "quit_app"):
            assert f"client\t{name}\tok" in rows
        for name in ("pair_host", "pair", "quit_app"):
            assert f"client\t{name}\terror" in rows
        if h.WIN:
            assert rows.count("client\tpair\terror") == 4
        print(f"PASS {key} {len(rows)} calls, declined PIN, authenticated pending pair and "
              "pair_host, status, library, quit, denial, stale catalog", flush=True)
    for row in reference:
        print(row)
    print("PASS client loopback 4 consumers and identical reports", flush=True)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Loopback checks require assertions")
    if sys.argv[1:2] == ["--case"]:
        from scenarios import Scenario
        from linux_client import gamestream
        del sys.argv[1]
        for label, recover_host in [("pair", False), ("pair_host", True)]:
            root = Path.cwd() / label
            root.mkdir(mode=0o700)
            gamestream(Scenario, root, recover_host=recover_host)
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("prebuilt", type=Path)
        parser.add_argument("--dll-dir", type=Path, action="append", default=[])
        args = parser.parse_args()
        prebuilt = args.prebuilt.resolve(strict=True)
        dirs = [d.resolve(strict=True) for d in args.dll_dir]
        with TemporaryDirectory(prefix="loop-") as d, chdir(d):
            run(prebuilt, dirs)
