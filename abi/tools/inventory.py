#!/usr/bin/env python3
"""Inventory SDK operations and correlate per-binding LLVM execution evidence."""
import argparse
from collections import Counter, defaultdict
from contextlib import ExitStack
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tomllib

if __package__:
    from . import catalog
else:
    import catalog

CRATES = {
    "host": "worker",
    "host/portable": "",
    "host/portable/session": "",
    "host/security": "",
    "host/sandbox": "security,native,legacy",
    "host-plugins": "protected-state",
    "host-plugins/services": "",
    "host-plugins/reporting": "",
    "client": "",
    "plugins": "client-modules,owned-descriptors",
    "modules/updates": "",
    "runtime": "",
    "runtime/streaming": "",
    "runtime/launch-sdk": "",
    "runtime/multiseat": "",
    "groups": "",
    "groups/adapter": "trusted-embedding",
}

# Additional product modules have their own Cargo feature sets.
MODULES = {
    "modules/decode": "",
    "modules/device-output": "",
    "modules/host/apollo-compat": "worker",
    "modules/host/audio": "",
    "modules/host/desktop-clipboard": "",
    "modules/host/display-engine": "capture",
    "modules/host/encode": "ffmpeg,native-nvenc,pyrowave,software-av1,updates",
    "modules/host/encode-pyrowave": "",
    "modules/host/encode-truehdr": "",
    "modules/host/input-devices": "",
    "modules/host/layers": "",
    "modules/host/priority": "",
    "modules/host/remote-sessions": "worker",
    "modules/host/steam-library": "",
    "modules/host/virtual-screen": "",
    "modules/hud": "",
    "modules/input": "",
    "modules/client/input": "",
    "modules/host/input": "",
    "modules/redirection": "client,host",
    "modules/seat-helpers": "",
    "modules/usbip": "",
    "modules/web-console": "",
}

TARGET_CRATES = {"host/sandbox/windows": ""}


def features_for(crate):
    return (CRATES | MODULES | TARGET_CRATES)[crate]


CATALOG_ROLES = {"shared", "client", "host-protocol-values", "host-modules",
                 "client-modules", "host-managers", "client-managers"}


def catalog_roles(value):
    """Require an explicit, complete set of enabled roles for a partial build."""
    roles = value.split(",")
    if not set(roles) <= CATALOG_ROLES or len(set(roles)) != len(roles):
        raise argparse.ArgumentTypeError("expected distinct roles from " + ", ".join(sorted(CATALOG_ROLES)))
    return set(roles) | {"shared"}


def linked_contract(root, domain, roles):
    table = root / "contracts" / (domain + ".tsv")
    mapping = table.parent / "roles" / table.name
    if roles is None or not mapping.is_file():
        return table.read_bytes()
    selected = bytearray()
    entries = mapping.read_text(encoding="utf-8").splitlines()
    for row, permission in zip(table.read_bytes().splitlines(keepends=True), entries, strict=True):
        name, role = permission.split("\t")
        if name.encode() != row.partition(b"\t")[0] or role not in CATALOG_ROLES:
            raise ValueError(f"role assignment does not match {domain}.{name}")
        if role in roles:
            selected.extend(row)
    return bytes(selected)


def read_doc(args, crate):
    manifest = args.root / crate / "Cargo.toml"
    package = tomllib.loads(manifest.read_text())
    name = package.get("lib", {}).get("name", package["package"]["name"].replace("-", "_"))
    if not args.reuse:
        toolchain = [] if args.toolchain == "PATH" else ["+" + args.toolchain]
        command = ["cargo", *toolchain, "rustdoc", "--locked", "--lib",
                   "--manifest-path", str(manifest), "--target-dir", str(args.target_dir)]
        if args.target:
            command.extend(["--target", args.target])
        if args.offline:
            command.append("--offline")
        if crate == "groups/adapter":
            # The worker loader is a standalone binary. Only inspect the
            # public Rust API for applications embedding a trusted table.
            command.append("--no-default-features")
        if features_for(crate):
            command.extend(["--features", features_for(crate)])
        # Hosts also call public #[doc(hidden)] APIs such as queued activities.
        # Keep private items and test-only features out of the public profile.
        subprocess.run(command + ["--", "-Z", "unstable-options",
                                  "--document-hidden-items", "--output-format", "json"],
                       check=True, cwd=args.root, stdout=sys.stderr)
    directory = args.target_dir / args.target if args.target else args.target_dir
    doc = json.loads((directory / "doc" / (name + ".json")).read_bytes())
    if args.target and doc["target"]["triple"] != args.target:
        raise ValueError(f"Unexpected Rust target in {name} docs")
    if doc["includes_private"] or doc["index"][str(doc["root"])]["name"] != name:
        raise ValueError(f"Unexpected rustdoc input for {name}")
    return doc


def declarations(root, crate, doc):
    """Report public operations and values of local types, including trait declarations."""
    index, paths = doc["index"], doc["paths"]
    # Cargo records spans relative to the owning workspace, including #[path].
    # host/portable/session belongs to host even though portable is a workspace.
    workspace = root / ("host" if crate == "host/portable/session" else crate.split("/")[0])
    if crate == "host/portable":
        workspace = root / crate
    # Rustdoc can also index methods by path when documentation links to them.
    associated = {str(mid) for item in index.values() for kind in ("trait", "impl")
                  for mid in item["inner"].get(kind, {}).get("items", [])}
    for key, entry in index.items():
        if entry["crate_id"] != 0:
            continue
        body = entry["inner"]
        if "trait" in body and entry["visibility"] == "public":
            kind, owner, items = "trait", key, body["trait"]["items"]
        elif "impl" in body and body["impl"]["trait"] is None:
            impl = body["impl"]
            owner = str(impl["for"].get("resolved_path", {}).get("id"))
            kind, items = "inherent", impl["items"]
        elif {"function", "constant", "static"}.intersection(body) and key in paths and key not in associated:
            kind, owner, items = "free", key, [key]
        else:
            continue
        if owner not in paths or paths[owner]["crate_id"] != 0:
            continue
        for mid in items:
            method = index[str(mid)]
            fn = method["inner"].get("function")
            value = next((v for v in ("static", "constant", "assoc_const") if v in method["inner"]), None)
            if not fn and not value:
                continue
            if kind != "trait" and method["visibility"] != "public":
                continue
            path = list(paths[owner]["path"])
            if kind != "free":
                path.append(method["name"])
            span = method["span"]
            file, begin, end = None, None, None
            if span:
                location = (workspace / span["filename"]).resolve()
                if location.is_relative_to(root):
                    file = location.relative_to(root).as_posix()
                    begin, end = span["begin"][0], span["end"][0]
            row = dict(crate=crate, kind=value or kind, file=file, begin=begin, end=end)
            if value:
                yield dict(row, symbol="::".join(path))
            else:
                yield dict(row, operation="::".join(path), has_body=fn["has_body"])


def operations(root, crate, doc):
    """Return only callable declarations for independent target audits."""
    return (row for row in declarations(root, crate, doc) if "operation" in row)


def executed(root, filename):
    """Read positive code regions, ignoring non-code regions and skipped gaps."""
    report = json.loads(filename.read_bytes())
    if report.get("type") != "llvm.coverage.json.export":
        raise ValueError(f"Expected llvm-cov export in {filename}")
    hits = defaultdict(set)
    for unit in report["data"]:
        for function in unit["functions"]:
            if function["count"] <= 0:
                continue
            for start, _, _, _, count, fid, _, kind in function["regions"]:
                if count and kind == 0:
                    path = (root / function["filenames"][fid]).resolve()
                    if path.is_relative_to(root):
                        hits[str(path.relative_to(root))].add(start)
    if not any(file.startswith("abi/src/") for file in hits):
        raise ValueError(f"{filename} has no execution in abi/src/ for this checkout")
    return hits


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[2])
    parser.add_argument("--toolchain", default="nightly-2026-08-20",
                        help="rustup toolchain name, or PATH for a standalone JSON-capable rustdoc")
    parser.add_argument("--target-dir", type=Path, required=True)
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--reuse", action="store_true", help="read existing rustdoc JSON")
    parser.add_argument("--target", help="explicit Rust target triple for rustdoc")
    parser.add_argument("--modules", action=argparse.BooleanOptionalAction, default=True,
                        help="include first-party modules (default enabled)")
    parser.add_argument("--verify-library", action="store_true",
                        help="compare every linked domain contract against its source TSV")
    parser.add_argument("--catalog-roles", type=catalog_roles,
                        help="comma-separated roles enabled in a reduced --verify-library build")
    parser.add_argument("--dll-dir", type=Path, action="append", default=[],
                        help="trusted Windows library dependency directory (repeatable)")
    parser.add_argument("--require-all", action="store_true",
                        help="require all catalog domains and constants for this target in the linked build")
    parser.add_argument("--crate", choices=sorted(CRATES.keys() | MODULES.keys() | TARGET_CRATES.keys()), action="append", help="repeat to limit scope")
    parser.add_argument("--coverage", action="append", default=[], metavar="LANGUAGE=LLVM_JSON")
    parser.add_argument("--library", type=Path, help="probe a trusted SDK library through Python")
    args = parser.parse_args()
    args.root = args.root.resolve()
    args.target_dir = args.target_dir.resolve()
    root = args.root / "abi"
    contracts = catalog.read_contracts(root)
    base, _ = catalog.read_parity(contracts, False, root)
    supplements = catalog.target_mappings(contracts, False, root)
    value_routes = catalog.value_mappings(contracts, False, root)
    domains = None
    library_sha256 = None
    linked_values = None
    if args.require_all:
        args.verify_library = True
    if args.verify_library and not args.library:
        parser.error("--verify-library requires --library")
    if args.catalog_roles and (args.require_all or not args.verify_library):
        parser.error("--catalog-roles requires --verify-library and excludes --require-all")
    if args.dll_dir and (sys.platform != "win32" or not args.library):
        parser.error("--dll-dir requires Windows and --library")
    if args.library:
        sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "bindings/python"))
        from streaming_sdk import SDK
        target = args.library.resolve()
        with target.open("rb") as stream:
            library_sha256 = hashlib.file_digest(stream, "sha256").hexdigest()
        with ExitStack() as paths:
            for path in args.dll_dir:
                paths.enter_context(os.add_dll_directory(str(path.resolve(strict=True))))
            library = SDK(target)
        domains = sorted(library.domains())
        if args.require_all and set(domains) != set(contracts):
            parser.error(f"library domain mismatch: {sorted(set(contracts) ^ set(domains))}")
        if args.verify_library:
            with library.open("bridge") as bridge:
                linked_values = set(json.loads(bridge.call("constants")))
                for domain in domains:
                    if domain not in contracts:
                        parser.error(f"unknown domain in library: {domain}")
                    table = bridge.call("catalog", domain.encode())
                    if table != linked_contract(root, domain, args.catalog_roles):
                        parser.error(f"stale operation catalog in library for {domain}")
    reports = {}
    for item in args.coverage:
        name, sep, file = item.partition("=")
        if not name or not sep or name in reports:
            parser.error("Specify each --coverage as a unique LANGUAGE=LLVM_JSON")
        reports[name] = executed(args.root, Path(file))
    rows, values, metadata = [], [], {}
    crates = args.crate or list(CRATES) + (list(MODULES) if args.modules else [])
    if not args.crate and (catalog.platform(args.target or "") == "windows"
                           or (not args.target and sys.platform == "win32")):
        crates += list(TARGET_CRATES)
    for crate in crates:
        if crate in metadata:
            parser.error(f"Duplicate crate {crate}")
        doc = read_doc(args, crate)
        metadata[crate] = dict(target=doc["target"]["triple"], version=doc["crate_version"],
                               features=features_for(crate), format=doc["format_version"])
        for row in declarations(args.root, crate, doc):
            (values if "symbol" in row else rows).append(row)
    values.sort(key=lambda r: (r["crate"], r["symbol"]))
    rows.sort(key=lambda r: (r["operation"], r["file"] or "", r["begin"] or 0))
    matched_values = set()
    for row in rows + values:
        platform = catalog.platform(metadata[row["crate"]]["target"])
        if "operation" in row:
            key = (row["crate"], row["operation"])
            mapping = supplements.get(platform, {}).get(key, base.get(key))
        else:
            key = (row["crate"], row["symbol"])
            mapping = value_routes.get(platform, {}).get(key, value_routes["public"].get(key))
            if mapping and mapping.route == "bridge.constants":
                matched_values.add(row["symbol"])
        row["strategy"] = mapping.strategy if mapping else "gap"
        row["route"] = mapping.route if mapping else "-"
        row["notes"] = mapping.notes if mapping else ""
        row["review"] = row["route"].split(".")[0] if row["strategy"] != "gap" else "unassigned"
        if "symbol" in row:
            continue
        row["span_hits"] = sorted(name for name, files in reports.items()
                                  if row["has_body"] and row["file"] and
                                  any(row["begin"] <= line <= row["end"]
                                      for line in files.get(row["file"], ())))
    if args.require_all and matched_values != linked_values:
        parser.error(f"library constant mismatch: {sorted(matched_values ^ linked_values)}")
    queues = Counter(r["review"] for r in rows)
    missing = None if domains is None else sorted(set(queues) - set(domains) - {"unassigned"})
    profile = {"catalog_roles": sorted(args.catalog_roles)} if args.catalog_roles else {}
    json.dump(dict(**profile, crates=metadata, reports=sorted(reports), domains=domains,
                   library_sha256=library_sha256, contracts_verified=args.verify_library,
                   missing_review_domains=missing, strategies=Counter(r["strategy"] for r in rows),
                   counts=Counter(r["kind"] for r in rows),
                   linked_constants=sorted(linked_values) if linked_values is not None else None,
                   review_queues=queues,
                   operations=rows, values=values), sys.stdout, indent=2)
    print()


if __name__ == "__main__":
    main()
