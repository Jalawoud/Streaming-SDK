"""Linux. Compare full client controls in an explicitly approved CPU encoder."""
import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import re
import runpy
import shlex
import subprocess
import sys
from tempfile import TemporaryDirectory
import time
import tomllib

from module_values import write_evidence
from run import ABI, HERE, SDK, build_worker, digest
from streaming_sdk import SDKError
from transport import check, direct, isolated

OP = dict(interface="streaming.worker", major=1, operation="encoder")
BASE = {"libc.so.6", "libm.so.6", "libdl.so.2", "libpthread.so.0", "librt.so.1",
        "libgcc_s.so.1", "libstdc++.so.6", "ld-linux-x86-64.so.2", "ld-linux-aarch64.so.1"}
# Limit even the explicitly authorized names to these system media dependencies.
LIB = re.compile(r"lib(asound|GL|SDL2-2\.0|freetype|wayland-client|ssl|crypto|avcodec|avutil|swscale|opus)"
                 r"\.so\.\d+(\.\d+)*")
LOADERS = {"x86_64": "/lib64/ld-linux-x86-64.so.2", "aarch64": "/lib/ld-linux-aarch64.so.1"}


def build(target):
    target.mkdir(parents=True, exist_ok=True)
    obj = target / "software_media.o"
    flags = subprocess.check_output(["pkg-config", "--cflags", "libavcodec", "libavutil", "opus"], text=True)
    subprocess.run(["cc", "-std=c11", "-Wall", "-Wextra", "-Werror", *shlex.split(flags),
                    "-c", HERE / "software_media.c", "-o", obj], check=True)
    worker = target / "software-media"
    options = dict(CARGO_TARGET_DIR=str(target), STREAMING_PYRO_LIB_DIR="")
    libs = build_worker(target, HERE / "software_media.rs", worker, objects=[obj],
                        features="client,host-api", lto=True, env=options)
    owner, = [f for f in libs["streaming_abi"] if f.suffix == ".so"]
    return owner.resolve(), worker


def inspect(image):
    if not 0 < image.stat().st_size <= 64 << 20:
        raise ValueError("expected a bounded worker image")
    text = subprocess.check_output(["/usr/bin/readelf", "-dW", image], text=True,
                                   env={**os.environ, "LC_ALL": "C"})
    assert not re.search(r"\((?:RPATH|RUNPATH|FILTER|AUXILIARY|AUDIT|DEPAUDIT)\)", text)
    dependencies = set(re.findall(r"\(NEEDED\).*?\[(.*?)\]", text))
    assert "libc.so.6" in dependencies
    roots = sorted(dependencies - BASE)
    assert all(LIB.fullmatch(name) for name in roots), roots
    assert any(name.startswith("libavcodec.") for name in roots) and "libopus.so.0" in roots
    return roots


def no_approval(sdk, resources):
    requests = []

    def must_not_load(method, data):
        requests.append(method)
        return b""

    config = dict(policy=dict(rules=[dict(operation=OP, access="ordinary")]), resources=resources)
    with sdk.open("sandbox", config, must_not_load) as sandbox:
        scope = check(sandbox, "resources")["scope"]
        request = dict(owner="example.utility", scope=scope, revision=1,
                       request=dict(required=[]), approved=[])
        assert sandbox.call_json("activate", request) is True
        try:
            check(sandbox, "spawn")
        except SDKError as error:
            assert "missing worker grant for encoder" in str(error), error
        else:
            raise AssertionError("software dependencies need explicit approval")
        assert requests == []
    print("unapproved encoder denied before loading image", flush=True)


@contextmanager
def control(image, resources):
    # A direct executable, without an SDK supervisor or grant. Keep loopback
    # inside a separate namespace here too. Bind only the same installed
    # dependencies via the SDK's normal read-only resolver.
    helper = runpy.run_path(str(ABI.parent / "host/sandbox/src/encoder.py"))
    mounts = helper["encoder_mounts"](resources["encoder"])
    loader = LOADERS[os.uname().machine]
    print("direct system library mounts", mounts.count("--ro-bind"), flush=True)
    launcher = ["/usr/bin/bwrap", "--unshare-user", "--unshare-net", "--unshare-pid",
                "--die-with-parent", "--new-session", "--cap-drop", "ALL", "--clearenv",
                "--ro-bind", str(image), "/worker", "--ro-bind", loader, loader,
                *mounts, "--remount-ro", "/", "--chdir", "/", "--"]
    with direct(Path("/worker"), "M", launcher=launcher) as pipe:
        yield pipe


def receive(label, context, expected):
    started = time.perf_counter()
    with context as pipe:
        pipe.write(b"\x01")
        result = pipe.frame()
    elapsed = (time.perf_counter() - started) * 1000
    assert result.pop("granted") is (label == "isolated")
    assert result["version"] == result["viewer"] == expected
    assert result["action"] == dict(action="Launch", resume=False)
    assert result["plan"] == dict(window="windowed", effective_window="borderless",
                                  vsync=True, pacing=True, latency=1)
    assert result["mode"] == dict(width=320, height=256, fps=60, pixels=81920)
    picture = result["codecs"]["ffv1"]
    sound = result["codecs"]["opus"]
    assert 0 < picture["bytes"] <= (1 << 20) and 0 < sound["bytes"] <= 1275
    assert 0 < picture["crc"] <= 0xffffffff and 0 < sound["crc"] <= 0xffffffff
    print(label, "software media ok", "version=" + expected, "mode=320x256x60 effective=borderless",
          "loopback_probes=1 launch_requests=0 idle=Launch decoded_yuv_bytes=122880 pcm_samples=480",
          f"ffv1_bytes={picture['bytes']} ffv1_crc={picture['crc']:08x}",
          f"opus_bytes={sound['bytes']} opus_crc={sound['crc']:08x}", f"end_to_end_ms={elapsed:.2f}",
          flush=True)
    return result


def evidence(path):
    qualifier = "Full playback in a CPU encoder with reviewed library selectors. "
    write_evidence(path, "software media", [
        ("software_media.rs#fn version(", "abi.viewer/", "runtime.version",
         qualifier + "The viewer reported the playback manifest version."),
        ("software_media.rs#fn version(", "abi.client/", "version",
         qualifier + "The client reported the playback manifest version."),
        ("software_media.rs#fn main(", "abi.client/", "mode presentation",
         qualifier + "Client mode drove a lossless 320×256 software encode/decode. "
         "Window and latency decisions matched. No display or host inputs were opened."),
        ("software_media.rs#fn decision(", "abi.client/", "session_action",
         qualifier + "A synthetic probe inside private loopback proposed Launch. A conflicting "
         "resume failed. No session, host network or pairing was used."),
    ])


def main():
    if not __debug__ or sys.platform != "linux":
        raise RuntimeError("requires Linux with Python assertions")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target-dir", type=Path, help="build only")
    parser.add_argument("--owner", type=Path)
    parser.add_argument("--worker", type=Path)
    parser.add_argument("--approve-image", help="SHA-256 of the reviewed fixture")
    parser.add_argument("--approve-libraries", help="exact comma-separated installed SONAMEs")
    parser.add_argument("--evidence", type=Path)
    args = parser.parse_args()
    if args.target_dir and not any([args.owner, args.worker, args.approve_image,
                                    args.approve_libraries, args.evidence]):
        owner, worker = build(args.target_dir.resolve())
    elif all([args.owner, args.worker, args.approve_image, args.approve_libraries]) and not args.target_dir:
        owner, worker = args.owner.resolve(strict=True), args.worker.resolve(strict=True)
    else:
        parser.error("build with --target-dir or supply --owner --worker --approve-image --approve-libraries")
    roots = inspect(worker)
    sha = digest(worker)
    print("software media fixture worker_sha256=" + sha, "owner_sha256=" + digest(owner), flush=True)
    print("additional direct imports", ",".join(roots), flush=True)
    if args.target_dir:
        return
    approved = sorted(args.approve_libraries.split(","))
    # SDL2-compat opens SDL3 dynamically. The operator must grant it by name.
    choices = [roots]
    if "libSDL2-2.0.so.0" in roots:
        choices.append(sorted([*roots, "libSDL3.so.0"]))
    if args.approve_image != sha or approved not in choices:
        parser.error("reviewed software image or exact library set did not match")
    print("approved libraries", ",".join(approved), flush=True)
    resources = dict(encoder=dict(render_node="", libraries=approved))
    sdk = SDK(owner)
    no_approval(sdk, resources)
    expected = tomllib.loads((ABI.parent / "runtime/Cargo.toml").read_text())["package"]["version"]
    with TemporaryDirectory() as temp:
        image = Path(temp) / "worker"
        with os.fdopen(os.open(image, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o700), "wb") as stream:
            stream.write(worker.read_bytes())
        assert inspect(image) == roots and digest(image) == sha
        first = receive("trusted", control(image, resources), expected)
        second = receive("isolated", isolated(sdk, image, "M", grants=[OP], resources=resources), expected)
        assert first == second and digest(image) == sha
    print("matched User approval", json.dumps(OP), "no device, channel, file or network grants", flush=True)
    if args.evidence:
        evidence(args.evidence)


if __name__ == "__main__":
    main()
