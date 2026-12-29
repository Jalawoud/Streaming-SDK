"""Run the signed CPU frame processor in the platform's real isolation."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys

SDK = Path(__file__).resolve().parents[1]
TEST = "signed_cpu_processor_matches_direct_output"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release", action="store_true")
    args = parser.parse_args()
    if sys.platform not in {"win32", "linux"}:
        parser.error("native Windows or Linux is required")
    profile = ["--release"] if args.release else []
    invocation = [
        "cargo", "build", "--manifest-path", "host/Cargo.toml",
        "--features", "worker", "--locked", "--example", "cpu_processor",
        "--message-format=json-render-diagnostics", *profile,
    ]
    output = subprocess.check_output(invocation, cwd=SDK)
    paths = {
        line["executable"] for line in map(json.loads, output.splitlines())
        if line["reason"] == "compiler-artifact" and line["target"]["name"] == "cpu_processor"
        and line.get("executable")
    }
    if len(paths) != 1:
        raise RuntimeError("expected one built CPU processor executable")
    env = dict(os.environ, STREAMING_TEST_CPU_PROCESSOR=paths.pop())
    test = subprocess.run([
        "cargo", "test", "--manifest-path", "host-plugins/Cargo.toml",
        "--locked", "--test", "cpu_processor", *profile,
        "--", "--ignored", "--exact", TEST, "--nocapture", "--test-threads=1",
    ], cwd=SDK, env=env, stdout=subprocess.PIPE)
    sys.stdout.buffer.write(test.stdout)
    test.check_returncode()
    if b"PASS CPU processor sha256=" not in test.stdout:
        raise RuntimeError("signed CPU processor verification did not run")


if __name__ == "__main__":
    main()
