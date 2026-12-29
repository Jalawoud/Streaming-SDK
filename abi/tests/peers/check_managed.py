"""Compare a portable .NET 8 peer with an existing native headless run."""
import argparse
from contextlib import chdir
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory

import compare_headless
from headless import ABI_NAME, SUITE, WIN, digest, fixtures, settings, verified_files

FILES = ("Consumer.dll", "Consumer.deps.json", "Consumer.runtimeconfig.json", "Streaming.Sdk.dll")


def replay(reports, managed, lib, dirs, dotnet):
    platform = "windows" if WIN else "linux"
    compare_headless.verify(reports, platform)
    summary = json.loads((reports / "summary.json").read_text(encoding="utf-8"))
    if digest(lib / ABI_NAME) != summary["sha256"][ABI_NAME]:
        raise ValueError("Use the same native library as the four reference consumers")
    shutil.copyfile(lib / ABI_NAME, ABI_NAME)
    inputs = {name: digest(managed / name) for name in FILES}
    for name, expected in inputs.items():
        shutil.copyfile(managed / name, name)
        assert digest(Path(name)) == expected
        print(f"{expected}  {name}", flush=True)
    # This independent run creates fresh test providers and synthetic module
    # signatures. Compare outcomes, never the installation-specific identities.
    fixtures()
    env = settings(dirs)
    env.update(DOTNET_CLI_TELEMETRY_OPTOUT="1", DOTNET_CLI_HOME=env["HOME"],
               DOTNET_NOLOGO="1", DOTNET_GENERATE_ASPNET_CERTIFICATE="false")
    subprocess.run([sys.executable, "-B", SUITE / "headless.py", "--setup"], env=env, check=True)
    hashes = verified_files()
    assert hashes[ABI_NAME] == summary["sha256"][ABI_NAME]
    assert all(digest(Path(name)) == expected for name, expected in inputs.items())
    env.update(STREAMING_PEER_REPORT=str(Path.cwd() / "managed.tsv"),
               STREAMING_PEER_DETAILS=str(Path.cwd() / "assertions.tsv"))
    subprocess.run([sys.executable, "-B", SUITE / "headless_cases.py", dotnet,
                    str(Path("Consumer.dll").resolve())], check=True, env=env)
    after = verified_files()
    # broker_cases.py writes two synthetic configs during its calls.
    assert after.keys() - hashes.keys() <= {"broker-encoder/config.json", "broker-processor/config.json"}
    assert all(after.get(key) == expected for key, expected in hashes.items())
    assert all(digest(Path(name)) == expected for name, expected in inputs.items())
    for folder, path in (("reports", Path("managed.tsv")), ("details", Path("assertions.tsv"))):
        if path.read_bytes() != (reports / folder / "C.tsv").read_bytes():
            raise ValueError(f"Managed {folder} differ from native {platform} controls")
        print(f"{digest(path)}  {folder}/managed.tsv")
    print(f"PASS {platform} C# matched all {summary['per_binding']['calls']} native outcomes and assertions")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reports", type=Path, required=True, help="output of headless.py")
    parser.add_argument("--managed", type=Path, required=True, help="trusted build of Consumer.csproj")
    parser.add_argument("--lib-dir", type=Path, required=True)
    parser.add_argument("--dll-dir", type=Path, action="append", default=[])
    args = parser.parse_args()
    runtime = shutil.which("dotnet")
    if not runtime or not __debug__ or sys.platform not in {"linux", "win32"}:
        parser.error("Use native Linux or Windows, dotnet 8 and Python 3.11+ with assertions enabled")
    inputs = [p.resolve(strict=True) for p in (args.reports, args.managed, args.lib_dir)]
    roots = [p.resolve(strict=True) for p in args.dll_dir]
    with TemporaryDirectory(prefix="sdk-managed-") as tmp, chdir(tmp):
        replay(*inputs, roots, runtime)
