"""Exercise the actual stage collectors with the two optional Windows SDK executables."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

PEER = "libexec/streaming-peer-worker.exe"
STATE = "vibeshine-module-state.exe"


def exercise(args, app, source, scratch):
    setup = source.resolve() / "packaging/windows/setup"
    spec = setup / "Product.json"
    if json.loads(spec.read_text(encoding="utf-8-sig"))["Name"] != app:
        raise RuntimeError(f"wrong package spec for {app}")
    framework = Path(os.environ["SystemRoot"]) / "Microsoft.NET/Framework64/v4.0.30319"
    exe = scratch / (app + "-collector.exe")
    subprocess.run([args.compiler, "/nologo", "/target:exe", "/platform:x64", "/nowarn:0649",
                    "/deterministic+", "/r:" + str(framework / "System.Xml.Linq.dll"),
                    "/r:" + str(framework / "System.Web.Extensions.dll"),
                    "/out:" + str(exe), setup / "build/Package.cs"], check=True, timeout=90)

    # Deliberately partial payloads must reach CheckStage after Collect has
    # accepted every file. No MSI is created and no driver is needed.
    missing = "Missing dependency: " + ("Amaterasu.cmd" if app == "Amaterasu" else "tsuki.exe")

    def check(case, entries, message):
        path = scratch / app / case
        root = path / "payload"
        root.mkdir(parents=True)
        shutil.copyfile(spec, path / "Product.json")
        for name, image in entries.items():
            dest = root / name
            dest.parent.mkdir(parents=True, exist_ok=True)
            if image is None:
                dest.write_bytes(b"invalid image")
            else:
                shutil.copyfile(image, dest)
        proc = subprocess.run([exe, "author"], cwd=path, capture_output=True, timeout=15)
        if proc.returncode != 1 or message.encode() not in proc.stderr or (path / "Product.wxs").exists():
            raise RuntimeError(f"{app} {case} unexpected collector output {proc!r}")
        print(f"PASS {app} {case}  {message}")

    if app == "Tsuki" and args.sdl2_compat:
        pair = {"SDL2.dll": args.sdl2_compat, "UI/SDL3.dll": args.sdl3}
        check("ui-only", pair, "Missing backend dependency: SDL3.dll (SDL2-compat)")
        check("matching-pair", {**pair, "SDL3.dll": args.sdl3}, missing)
    check("optional", {}, missing)
    check("peer", {PEER: args.peer}, missing)
    check("state", {STATE: args.state}, missing if app == "Amaterasu"
          else "Unexpected file in stage: " + STATE)
    if app == "Amaterasu":
        check("both", {PEER: args.peer, STATE: args.state}, missing)
        check("invalid-state", {STATE: None}, "Invalid PE: " + STATE)
    check("invalid-peer", {PEER: None}, "Invalid PE: " + PEER)
    for label, name in (("wrong-folder", "streaming-peer-worker.exe"),
                        ("different-helper", "libexec/other.exe")):
        check(label, {name: args.peer}, "Unexpected file in stage: " + name)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("compiler", "amaterasu", "tsuki", "peer", "state"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--sdl2-compat", type=Path)
    parser.add_argument("--sdl3", type=Path)
    args = parser.parse_args()
    if bool(args.sdl2_compat) != bool(args.sdl3):
        parser.error("supply --sdl2-compat and --sdl3 together")
    if os.name != "nt":
        parser.error("runs on x64 Windows with the release C# compiler")
    for file in (args.peer, args.state):
        with file.open("rb") as src:
            print(file.name, hashlib.file_digest(src, "sha256").hexdigest())
    with tempfile.TemporaryDirectory() as tmp:
        for app, path in (("Amaterasu", args.amaterasu), ("Tsuki", args.tsuki)):
            exercise(args, app, path, Path(tmp))


if __name__ == "__main__":
    main()
