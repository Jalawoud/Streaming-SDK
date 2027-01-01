#!/usr/bin/env python3
"""Keep application identity out of SDK packages, entry points, paths and diagnostics."""
from pathlib import Path
import argparse
import json
import os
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

brand = re.compile(r"(?i)\b(?:m[0-9]+_|moonlight[ _-]?7|tsuki|amaterasu|vibeshine|vibepollo)")
for directory in ("abi/include", "client/include", "host/portable/include", "host-plugins/capi/include"):
    for header in (root / directory).glob("*.h*"):
        for line, text in enumerate(header.read_text().splitlines(), 1):
            if brand.search(text):
                errors.append(f"{header}:{line}: branded API declaration")

# Only isolated v1 workers accept pre-rename binaries. Keep the public
# headers, nonisolated loaders and all unrelated entry points brand-free.
clock_names = {"m7_get_pacing_v1", "m7_configure_pacing_v1", "m7_vrr_deadline_v1",
               "m7_vrr_playout_v6_smooth", *(f"m7_vrr_playout_v{i}" for i in range(1, 7))}
worker_compat = {
    "modules/client/core-vrr/plugin.cpp": clock_names,
    "modules/client/core-vrr/worker.cpp": clock_names | {"m7_support_v1"},
    "runtime/native/external/media_worker.cpp": {"m7_get_media_v1", "m7_get_provider_v1"},
}
legacy = re.compile(r'(?i)\bm[0-9]+(?:_|filt[0-9]+\b)|\.m[0-9]+\b|"m[0-9]+"')
pairing = re.compile(r'(?i)\b(?:tsuki|amaterasu|vibeshine)[-_]?(?:pair(?:port|cert|version|qr)|qr-v)')
for directory in ("plugins/src", "plugins/native", "modules/client", "runtime/native",
                  "runtime/src", "host-runtime/crates/core/src"):
    for source in (root / directory).rglob("*"):
        if source.suffix not in {".c", ".cpp", ".h", ".hpp", ".rs"} or not source.is_file():
            continue
        text = source.read_text()
        for symbol in worker_compat.get(source.relative_to(root).as_posix(), ()):
            text = re.sub(r"\b" + re.escape(symbol) + r"\b", "", text)
        if legacy.search(text) or pairing.search(text):
            errors.append(f"{source}: legacy plugin or application-specific pairing name")

# Inspect attribution sites, not arbitrary string literals. Storage owners,
# worker callers and signed package IDs have separate compatibility rules.
diagnostic_id = re.compile(
    r'\b(?:diagnostic_logger|logger|plugin_network|push_named|with_owner|Logger::stderr)\(\s*'
    r'|\blet\s+(?:log_)?owner\s*=\s*(?:format!\(\s*)?'
    r'|\bconst\s+(?:MODULE_ID|LOG_OWNER)\s*:\s*&str\s*=\s*'
)
# Check direct path and diagnostic literals. Protocol tokens, deployed helper
# filenames and IDs supplied by the embedding app are separate contracts.
app_name = re.compile(r"tsuki|amaterasu", re.I)
literal_site = re.compile(
    r'(?:\b(?:join|with_extension|with_file_name|filePath|Path::new|PathBuf::from|'
    r'log(?:_\w+)?|trace|debug|info|warn|error|e?println|qWarning|qCritical)!?\(\s*'
    r'|#\[ignore\s*=\s*|\b(?:origin|SourceName)\s*[:=]\s*\*?|\b\w+\s*/\s*'
    r'|(?:Write-(?:Warning|Error|Host)|throw)\s+|\$(?:name|path)\s*=\s*)'
    r"""(?:format!\(\s*)?b?r?#*(['"])([^\n]*?)\1"""
)
for path, folders, files in os.walk(root):
    folders[:] = [f for f in folders if f not in {".git", "target", "node_modules"}]
    for name in files:
        if not name.endswith((".rs", ".cpp", ".h", ".py", ".ps1", ".cs")):
            continue
        source = Path(path) / name
        if app_name.search(name):
            errors.append(f"{source}: application-specific source filename")
        text = source.read_text()
        if app_name.search(text):
            for site in literal_site.finditer(text):
                if app_name.search(site[2]):
                    line = text.count("\n", 0, site.start()) + 1
                    errors.append(f"{source}:{line}: application-specific path or diagnostic")
        if source.suffix != ".rs":
            continue
        if source == root / "host-plugins/src/logging.rs":
            for owner in re.findall(r'pub const \w+: &str = "([^"]+)"', text):
                if not re.fullmatch(r"host(?:\.[a-z][a-z0-9-]*){2}", owner) or brand.search(owner):
                    errors.append(f"{source}: invalid built-in diagnostic ID {owner}")
        if not brand.search(text):
            continue
        for site in diagnostic_id.finditer(text):
            if text.startswith('"', site.end()) and brand.match(text, site.end() + 1):
                line = text.count("\n", 0, site.start()) + 1
                errors.append(f"{source}:{line}: branded diagnostic or hook ID")

builder = (root / "modules/release/build.py").read_text()
release_ids = set(re.findall(r'yield "([^"]+)"', builder))
pattern = re.compile(r"(?:client|host|shared)(?:\.[a-z][a-z0-9-]*){2}")
if not release_ids:
    errors.append("No module builds found")
for name in release_ids:
    if not pattern.fullmatch(name):
        errors.append(f"Invalid release ID in module builder: {name}")

# Worker IDs come from role names, which may include a provider suffix.
workers = (root / "plugins/src/workers.rs").read_text()
worker_ids = {"client.worker." + role for role in re.findall(r'worker!\("([^"]+)"\)', workers)}

for app in args.app:
    seen = set()
    for item in json.loads((app / "updates/channels.json").read_text())["modules"]:
        name = item["id"]
        if name in worker_ids:
            if item["contract"] != "client-worker/3":
                errors.append(f"{app}: invalid worker contract for {name}")
        elif not pattern.fullmatch(name):
            errors.append(f"{app}: invalid release ID {name}")
        if name in seen:
            errors.append(f"{app}: duplicate release ID {name}")
        seen.add(name)
        if name not in release_ids and name not in worker_ids:
            errors.append(f"{app}: no release builder for {name}")

if errors:
    raise SystemExit("\n".join(errors))
print("SDK package names, headers, paths and diagnostics verified")
