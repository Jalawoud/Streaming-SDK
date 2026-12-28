#!/usr/bin/env python3
"""Keep application identity out of package names and new public entry points."""
from pathlib import Path
import argparse
import json
import re
import tomllib

root = Path(__file__).resolve().parents[1]
parser = argparse.ArgumentParser()
parser.add_argument("--app", type=Path, action="append", default=[],
                    help="also check the consumer's updates/channels.json")
args = parser.parse_args()
errors = []
packages = {
    "abi": "streaming-abi",
    "abi/bindings/rust": "streaming-sdk",
    "client": "streaming-client-sdk",
    "runtime": "streaming-client-runtime",
    "plugins": "streaming-client-plugins",
    "host": "streaming-host-sdk",
    "host-runtime": "streaming-host-runtime",
    **{f"host-runtime/crates/{name}": f"streaming-host-{name}"
       for name in ("core", "gamepad-reports", "module-state", "multiuser", "windows-capture")},
    "host-plugins": "streaming-host-plugins",
    "host/portable": "streaming-portable",
    "runtime/streaming": "streaming-compat",
    "runtime/launch-sdk": "streaming-client-launch-sdk",
    "runtime/multiseat": "streaming-client-multiseat",
    "runtime/native/core-builtin": "streaming-client-core-worker",
    "plugins/capi": "streaming-client-plugins-c",
    "plugins/companion": "streaming-client-plugin-manager",
    "host-plugins/capi": "streaming-host-plugins-c",
    "host/security": "streaming-security",
    "host/sandbox": "streaming-sandbox",
    "modules/input": "streaming-input",
    "modules/client/input": "streaming-client-input",
    "modules/host/input": "streaming-host-input",
    "modules/decode": "streaming-client-decode",
    "modules/hud": "streaming-client-hud",
    "modules/device-output": "streaming-host-device-output",
    "modules/seat-helpers": "streaming-host-seat-helpers",
    "modules/web-console": "streaming-host-web-console",
}
for directory, expected in packages.items():
    manifest = root / directory / "Cargo.toml"
    if tomllib.loads(manifest.read_text())["package"]["name"] != expected:
        errors.append(f"{manifest}: expected {expected}")

for manifest in (root / "modules/host").glob("*/Cargo.toml"):
    name = tomllib.loads(manifest.read_text())["package"]["name"]
    if not name.startswith("streaming-host-"):
        errors.append(f"{manifest}: invalid host crate name {name}")

brand = re.compile(r"(?i)\b(?:m7|tsuki|amaterasu|vibeshine|moonlight[-_]?7)")
for directory in ("abi/include", "client/include", "host/portable/include", "host-plugins/capi/include"):
    for header in (root / directory).glob("*.h*"):
        for line, text in enumerate(header.read_text().splitlines(), 1):
            if brand.search(text):
                errors.append(f"{header}:{line}: branded API declaration")

builder = (root / "modules/release/build.py").read_text()
release_ids = set(re.findall(r'yield "([^"]+)"', builder))
pattern = re.compile(r"(?:client|host|shared)(?:\.[a-z][a-z0-9-]*){2}")
if not release_ids:
    errors.append("No module builds found")
for name in release_ids:
    if not pattern.fullmatch(name):
        errors.append(f"Invalid release ID in module builder: {name}")

for app in args.app:
    seen = set()
    for item in json.loads((app / "updates/channels.json").read_text())["modules"]:
        name = item["id"]
        if not pattern.fullmatch(name):
            errors.append(f"{app}: invalid release ID {name}")
        if name in seen:
            errors.append(f"{app}: duplicate release ID {name}")
        seen.add(name)
        if name not in release_ids:
            errors.append(f"{app}: no release builder for {name}")

if errors:
    raise SystemExit("\n".join(errors))
print("SDK package names and headers verified")
