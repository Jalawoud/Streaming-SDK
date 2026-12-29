"""Build a signed-provider fixture. No device is accessed by this builder."""
from argparse import ArgumentParser
import os
from pathlib import Path
import shlex
import subprocess
import sys

from isolated_utilities.build import ABI, WINDOWS, cargo, link_worker


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("--target-dir", type=Path, required=True)
    target = parser.parse_args().target_dir.resolve()
    source = Path(__file__).resolve().with_suffix("")
    target.mkdir(exist_ok=True, parents=True)
    output = target / "debug/examples" / ("signed_gpu_worker.exe" if WINDOWS else "signed_gpu_worker")
    objects = []
    if sys.platform == "linux":
        flags = shlex.split(subprocess.check_output(
            ["pkg-config", "--cflags", "libdrm"], text=True))
        obj = target / "signed-gpu-i915.o"
        subprocess.run([os.environ.get("CC", "cc"), "-std=c11", "-Wall", "-Wextra", "-Werror",
                        *flags, "-c", str(source / "i915.c"), "-o", str(obj)], check=True)
        objects.append(obj)
    elif not WINDOWS:
        parser.error("requires Linux or Windows")
    libraries = cargo(ABI, "host-api", target)
    # The two workspaces can resolve different serde features. Keep the
    # dependency search paths from both without shadowing the ABI owner.
    for name, files in cargo(ABI / "bindings/rust", "embedded,json", target).items():
        libraries[("binding_" if name in libraries else "") + name] = files
    crates = ("streaming_abi", "streaming_host_sdk", "streaming_sdk", "serde_json")
    link_worker(target, source / "worker.rs", output, libraries, crates, objects)
    print(output)


if __name__ == "__main__":
    main()
