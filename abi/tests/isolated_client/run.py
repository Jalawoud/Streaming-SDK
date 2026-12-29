"""Compare exactly one embedded SDK client worker directly and in the OS sandbox."""
import argparse
from contextlib import chdir
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE.parent / "isolated_utilities"), str(HERE.parents[1] / "bindings/python")]
from build import ABI, WINDOWS, build_worker
from streaming_sdk import SDK
from transport import direct, isolated
from verify import host_values, protocol, verify
import evidence

COMMON = "client-managers,client-modules,host-console"


def check_imports(worker):
    if not WINDOWS:
        return
    deps = subprocess.check_output(["objdump.exe", "-p", worker], text=True, errors="replace")
    dlls = {line.split("DLL Name:", 1)[1].strip().lower()
            for line in deps.splitlines() if "DLL Name:" in line}
    assert dlls, "unable to inspect worker imports"
    external = ("avcodec-", "avformat-", "avutil-", "swscale-", "swresample-",
                "sdl2", "sdl3", "libopus", "opus.", "libfreetype",
                "libgcc", "libstdc++", "libwinpthread", "libcrypto", "libssl")
    desktop = ("user32.", "dxgi.", "d3d11.", "d3d12.", "d3dcompiler_")
    missing = sorted(dll for dll in dlls if dll.startswith(external + desktop))
    assert not missing, f"worker requires desktop access or unstaged DLLs {missing}"


def build(target, protocol_values):
    target = target.resolve()
    target.mkdir(parents=True, exist_ok=True)
    worker = target / ("client-worker.exe" if WINDOWS else "client-worker")
    objects = []
    for name in ("fixture", "transport", "public"):
        obj = target / (name + ".o")
        subprocess.run([os.environ.get("CC", "gcc.exe" if WINDOWS else "cc"),
                        "-std=c11", "-Wall", "-Wextra", "-Werror", "-Wno-unused-parameter",
                        "-I", str(ABI.parent / "client/include"),
                        "-c", str(HERE / (name + ".c")), "-o", str(obj)], check=True)
        objects.append(obj)
    libraries = build_worker(
        target, HERE / "worker.rs", worker,
        extra=("serde", "openssl", "streaming_client_input", "streaming_client_plugins",
               "streaming_host_apollo", "streaming_host_remote_sessions",
               "streaming_host_network_reporting", "streaming_host_services", "streaming_host_seat_helpers"),
        objects=objects, features=COMMON + (",host-api,host-protocol-values"
                                           if protocol_values else ",host-managers,host-values"))
    files = libraries["streaming_abi"]
    owner, = [f for f in files if f.suffix == (".dll" if WINDOWS else ".so")]
    return owner.resolve(), worker


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def compare(sdk, worker, sha, role, label, check):
    def read(pipe):
        if role in {"P", "H"}:
            pipe.write(b"\x01")
        return pipe.frame()

    with TemporaryDirectory() as temp, chdir(temp):
        started = time.perf_counter()
        with direct(worker, role) as pipe:
            control = read(pipe)
        elapsed = time.perf_counter() - started
        assert not list(Path(temp).iterdir())
        print(f"trusted {label} ok", check(control), f"end_to_end_ms={elapsed * 1000:.2f}", flush=True)
        started = time.perf_counter()
        with isolated(sdk, worker, role) as pipe:
            result = read(pipe)
        elapsed = time.perf_counter() - started
    assert result == control and digest(worker) == sha
    print(f"isolated {label} ok", check(result), f"end_to_end_ms={elapsed * 1000:.2f}", flush=True)
    return result


def main():
    if not __debug__:
        raise RuntimeError("qualification requires Python assertions")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target-dir", type=Path)
    parser.add_argument("--build-only", action="store_true")
    parser.add_argument("--worker", type=Path)
    parser.add_argument("--owner", type=Path)
    parser.add_argument("--evidence", type=Path)
    parser.add_argument("--protocol-values", action="store_true", default=WINDOWS,
                        help="omit native host module metadata and the host manager (always on Windows)")
    args = parser.parse_args()
    if args.target_dir and not (args.worker or args.owner):
        owner, worker = build(args.target_dir, args.protocol_values)
    elif args.owner and args.worker and not (args.target_dir or args.build_only):
        owner, worker = args.owner.resolve(), args.worker.resolve()
    else:
        parser.error("use --target-dir DIR [--build-only] or --owner SDK --worker EXE")
    check_imports(worker)
    sha = digest(worker)
    print("client fixture", sys.platform, "protocol_values=" + str(args.protocol_values), "worker_sha256=" + sha,
          "owner_sha256=" + digest(owner), flush=True)
    if args.build_only:
        return
    sdk = SDK(owner)
    result = compare(sdk, worker, sha, "C", "client",
                     lambda reply: verify(sdk, reply, args.protocol_values))
    compare(sdk, worker, sha, "P", "protocol", protocol)
    compare(sdk, worker, sha, "H", "host", lambda reply: host_values(sdk, reply))
    if args.evidence:
        evidence.write(args.evidence, result)


if __name__ == "__main__":
    main()
