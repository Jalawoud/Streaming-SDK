"""Build private providers from the same locked worker SDK artifacts."""
import json
import os
from pathlib import Path
import subprocess
import sys


def build(manifest):
    with manifest.open(encoding="utf-8") as records:
        artifacts = [a for a in map(json.loads, records) if a["reason"] == "compiler-artifact"]
    # Cargo may use per-unit output directories instead of a common deps directory.
    directories = sorted({Path(f).parent for a in artifacts for f in a["filenames"]})
    library, = [f for a in artifacts if a["target"]["name"] == "streaming_host_sdk"
                for f in a["filenames"] if f.endswith(".rlib")]
    workers = ["worker_encoder", "worker_application"]
    if os.environ.get("STREAMING_TEST_I915_NODE"):
        workers.append("worker_processor")
    for name in workers:
        source = Path(__file__).with_name(f"{name}.rs")
        flags = []
        if name == "worker_processor":
            subprocess.run(["cc", "-std=c11", "-Wall", "-Wextra", "-Werror", "-pedantic",
                            "-c", source.with_suffix(".c"), "-o", "processor.o"], check=True)
            flags = ["-C", "link-arg=processor.o"]
        subprocess.run(["rustc", "--edition", "2024", "-Dwarnings", "-C", "strip=symbols",
                        "--extern", f"streaming_host_sdk={library}", *flags,
                        *(f"-Ldependency={p}" for p in directories), source,
                        "-o", name.replace("_", "-")], check=True)


if __name__ == "__main__":
    build(Path(sys.argv[1]))
