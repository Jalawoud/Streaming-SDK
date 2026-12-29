"""Provision a NEW private STREAMING_MODULES configuration from a trusted release build."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
from urllib.parse import urlsplit


def public_key(pem):
    # SubjectPublicKeyInfo for Ed25519 (RFC 8410). Never accept private key input.
    der = subprocess.check_output(["openssl", "pkey", "-pubin", "-inform", "PEM",
                                   "-in", str(pem), "-outform", "DER"])
    if len(der) != 44 or not der.startswith(bytes.fromhex("302a300506032b6570032100")):
        raise ValueError("expected an Ed25519 public key PEM")
    return der[-32:].hex()


def repository(base, output):
    root = Path(base)
    if root.is_absolute():
        if output.resolve().is_relative_to(root.resolve()):
            raise ValueError("keep the configuration and installed store outside the public feed")
        return lambda path: str(root / path)
    url = urlsplit(base)
    if (not base.startswith("https://") or not url.hostname or url.port == 0
            or any(c in base for c in "@?#\\") or any(not 33 <= ord(c) <= 126 for c in base)):
        raise ValueError("expected a direct HTTPS base or an absolute directory")
    return lambda path: f"{base.rstrip('/')}/{path}"


def pins(rows, ids, repo, key, allow_code):
    selected = {}
    for line in rows.splitlines():
        name, contract, target, _version = line.split("\t")
        if name not in ids:
            continue
        if name in selected:
            raise ValueError(f"ambiguous inventory for {name}")
        parts = [name, target, *contract.split("/")]
        if any(not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]*", part) for part in parts):
            raise ValueError("invalid module coordinates")
        data_only = target == "any" and (name, contract) in {
            ("host.input.devices", "vk-hid-evdev/1"), ("client.input.devices", "sdl-vk/1"),
            ("client.device.redirection", "redirection/1"),
        }
        if not data_only and not allow_code:
            raise ValueError(f"{name} requires --allow-code to trust this publisher for application code")
        entry = dict(repository=repo("/".join(parts)), key=key)
        if contract == "client-worker/3" or (
                name in ("host.input.devices", "client.input.devices") and target != "any"):
            entry["native"] = True
        selected[name] = entry
    if len(ids) != len(selected):
        raise ValueError("each requested ID must be unique and present in modules list")
    return selected


def inventory(app):
    # An ordinary list command on a modular launcher can replace active libraries.
    # Probe an isolated baseline without consulting installed sources.
    env = os.environ.copy()
    for name in ("STREAMING_MODULES", "STREAMING_MODULAR_HOST", "STREAMING_MODULAR_CLIENT"):
        env.pop(name, None)
    with tempfile.TemporaryDirectory() as scratch:
        if (app.parent / "components.json").is_file():
            root = Path(scratch)
            for item in app.parent.iterdir():
                if item.name in ("bundled", "core-plugins"):
                    shutil.copytree(item, root / item.name)
                elif item == app or item.name in ("components.json", "streaming-runtime") or ".so" in item.suffixes:
                    shutil.copy2(item, root / item.name)
            (root / "active").mkdir()
            app = root / app.name
        return subprocess.check_output([app, "modules", "list"], text=True, env=env, timeout=60)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path, help="installed application CLI or modular launcher")
    parser.add_argument("publisher", type=Path, help="trusted Ed25519 public key PEM")
    parser.add_argument("base", help="static HTTPS base or absolute feed directory")
    parser.add_argument("output", type=Path, help="new file in an existing private directory")
    parser.add_argument("ids", nargs="+", metavar="ID", help="explicit module IDs to authorize")
    parser.add_argument("--allow-code", action="store_true",
                        help="trust this key for the listed executable and UI providers")
    args = parser.parse_args()
    try:
        repo = repository(args.base, args.output)
        key = public_key(args.publisher)
        rows = inventory(args.app.resolve(strict=True))
        entries = pins(rows, args.ids, repo, key, args.allow_code)
        data = (json.dumps(entries, indent=2) + "\n").encode()
        if len(data) > 65536:
            raise ValueError("configuration exceeds SDK size limit")
        with os.fdopen(os.open(args.output, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600), "wb") as out:
            out.write(data)
        for name, entry in entries.items():
            print(name, entry["repository"], sep="\t")
    except (ValueError, OSError, subprocess.SubprocessError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
