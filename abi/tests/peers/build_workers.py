"""Build both private providers from the same locked worker SDK artifacts."""
import json
from pathlib import Path
import subprocess
import sys


def build(manifest):
    with manifest.open(encoding="utf-8") as records:
        artifacts = [a for a in map(json.loads, records) if a["reason"] == "compiler-artifact"]
    # Cargo may use per-unit output directories instead of a common deps directory.
    directories = sorted({Path(f).parent for a in artifacts for f in a["filenames"]})
    library, = [f for a in artifacts if a["target"]["name"] == "vibeshine_sdk"
                for f in a["filenames"] if f.endswith(".rlib")]
    for name in ("worker_encoder", "worker_application"):
        source = Path(__file__).with_name(f"{name}.rs")
        subprocess.run(["rustc", "--edition", "2024", "-Dwarnings", "-C", "strip=symbols",
                        "--extern", f"vibeshine_sdk={library}",
                        *(f"-Ldependency={p}" for p in directories), source,
                        "-o", name.replace("_", "-")], check=True)


if __name__ == "__main__":
    build(Path(sys.argv[1]))
