"""Opt in to read-only encoder transport checks on fresh Linux i915 DMA-BUFs."""
import argparse
from contextlib import contextmanager
from hashlib import sha256
import json
import os
from pathlib import Path
import shlex
from struct import pack
import subprocess
import sys
from tempfile import TemporaryDirectory

from build import ABI, HERE, build_worker, cargo

sys.path[:0] = [str(ABI / "bindings" / "python"), str(ABI / "tests" / "peers")]
import encoder_case
from encoder_cases import COMPLETE, CONFIG, OK, OUTPUT, completion, packet
from streaming_sdk import SDK
from transport import check


@contextmanager
def surface(helper, node, seed):
    device = os.open(node, os.O_RDWR | os.O_CLOEXEC | os.O_NOFOLLOW)
    try:
        # allocate_linear refuses non-render nodes and non-i915 drivers.
        buffer = helper.native.allocate_linear(device, helper.SIZE)
    finally:
        os.close(device)
    try:
        pattern = bytes((i * 31 + seed) % 256 for i in range(helper.SIZE))
        helper._access(buffer, pattern)
        fence = helper._fence(buffer)
        try:
            yield dict(fd=buffer, acquire_fence=fence, pitch=256, offset=0)
            assert helper._access(buffer) == pattern
        finally:
            os.close(fence)
    finally:
        os.close(buffer)


def exercise(helper, node, context, sdk, image):
    records = []
    with context(sdk, image) as (provider, prefix):
        route = dict(candidate="linear", config=dict(CONFIG, input="DmaBuf", **helper.SHAPE))
        candidate = dict(id="linear", name="Synthetic", hardware=False,
                         codecs=["H264"], inputs=["DmaBuf"])
        assert check(provider, prefix + "descriptor") == encoder_case.DESCRIPTOR
        assert check(provider, prefix + "enumerate") == {"Ok": [candidate]}
        assert provider.call_json(prefix + "probe", route) == OK
        assert check(provider, prefix + "handoff") == OK
        assert provider.call_json(prefix + "open", route) == OK
        for sequence, seed in [(23, 3), (24, 197)]:
            timing = dict(sequence=sequence, timestamp_ns=sequence * 100)
            with surface(helper, node, seed) as plane:
                header = dict(**timing, **helper.SHAPE, planes=[plane], color="Srgb",
                              fourcc=int.from_bytes(b"XR24", "little"), modifier=0)
                gamma = pack("<3I6H", 0, 9, 11, 7, 13, 59, 501, 611, 733)
                frame = packet(dict(DmaBuf=header), gamma)
                assert check(provider, prefix + "submit", frame) == completion(True)
                meta, data = provider.call(prefix + "poll").split(b"\n", 1)
                assert json.loads(meta) == dict(Output=dict(OUTPUT["Output"], **timing))
                assert data == bytes([0, 0, 1, 0x65, seed, 59])
                records.append([sequence, data.hex()])
        assert provider.call(prefix + "drain") == COMPLETE
        assert check(provider, prefix + "shutdown") is None
    return dict(bytes_per_surface=helper.SIZE, intact=True, frames=records)


def main():
    if not __debug__ or sys.platform != "linux" or os.geteuid() == 0:
        raise RuntimeError("Use an ordinary Linux account with Python assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target-dir", type=Path, required=True)
    parser.add_argument("--node", type=Path, required=True, help="Opt-in i915 render node")
    args = parser.parse_args()
    node, target = args.node.absolute(), args.target_dir.resolve()
    if (node.parent != Path("/dev/dri") or not node.name.startswith("renderD")
            or not node.name.removeprefix("renderD").isdigit()):
        parser.error("specify the intended /dev/dri/renderD... node")
    target.mkdir(exist_ok=True, parents=True)
    with TemporaryDirectory(dir=target) as directory:
        work = Path(directory)
        options = ["cc", "-std=c11", "-Wall", "-Wextra", "-Werror", "-fPIC"]
        flags = shlex.split(subprocess.check_output(
            ["pkg-config", "--cflags", "--libs", "libdrm"], text=True))
        helper = ABI / "tests" / "peers" / "fixture" / "processor_gpu.c"
        subprocess.run([*options, "-shared", helper, *flags, "-o", work / "libpeer_gpu.so"],
                       check=True)
        obj = work / "dma.o"
        subprocess.run([*options, "-c", HERE / "dma.c", "-o", obj], check=True)
        image = work / "surface-worker"
        build_worker(target, HERE / "dma.rs", image, objects=[obj])
        files = cargo(ABI, "host-managers", target)["streaming_abi"]
        owner, = [f for f in files if f.suffix == ".so"]
        sdk = SDK(owner.resolve())
        digest = sha256(image.read_bytes()).hexdigest()
        print("fixture linux worker_sha256=" + digest,
              "owner_sha256=" + sha256(owner.read_bytes()).hexdigest(), flush=True)
        # Reuse the same sync and CPU-access helper as the processor tests.
        previous = Path.cwd()
        try:
            os.chdir(work)
            import processor_gpu_cases
        finally:
            os.chdir(previous)
        direct = exercise(processor_gpu_cases, node, encoder_case.trusted, sdk, image)
        print("trusted dma ok", json.dumps(direct), flush=True)
        user = exercise(processor_gpu_cases, node, encoder_case.isolated, sdk, image)
        assert user == direct and sha256(image.read_bytes()).hexdigest() == digest
        print("user dma equal", json.dumps(user), flush=True)


if __name__ == "__main__":
    main()
