#!/usr/bin/env python3
"""Inventory SDK operations and correlate per-binding LLVM execution evidence."""
import argparse
from collections import Counter, defaultdict
import json
from pathlib import Path
import subprocess
import sys
import tomllib

CRATES = {
    "host": "worker",
    "host/portable": "",
    "host/portable/session": "",
    "host/security": "",
    "host/sandbox": "security",
    "host-plugins": "",
    "host-plugins/services": "",
    "host-plugins/reporting": "",
    "client": "",
    "plugins": "player-modules",
    "runtime": "",
    "runtime/streaming": "",
}

# Review queues only. A matching domain does not establish availability.
REVIEW = {
    "application": "application", "library": "application", "launch": "application",
    "state": "state", "settings": "state", "network": "network", "rtsp": "network",
    "interfaces": "interfaces", "audio": "audio", "stream": "capture",
    "frame_limiter": "capture", "frame_processor": "capture", "encoder": "encoder",
    "client": "protocol", "session": "session", "privileges": "diagnostics",
    "lifecycle": "diagnostics", "logging": "diagnostics", "outcome": "diagnostics",
    "trace": "diagnostics", "plugins": "viewer", "drivers": "reporting",
    "hooks": "hooks",
}


def queue(crate, path):
    if crate == "host-plugins" and path[1] == "updates":
        return "updates"
    if crate == "host":
        return REVIEW.get(path[1], "unassigned")
    return {
        "host/security": "security", "host/sandbox": "security",
        "host-plugins": "managers", "plugins": "managers",
        "runtime": "client", "host-plugins/services": "network",
        "host/portable": "session", "host/portable/session": "session",
        "client": "viewer", "runtime/streaming": "transport", "host-plugins/reporting": "reporting",
    }.get(crate, "unassigned")


def read_doc(args, crate):
    manifest = args.root / crate / "Cargo.toml"
    package = tomllib.loads(manifest.read_text())
    name = package.get("lib", {}).get("name", package["package"]["name"].replace("-", "_"))
    if not args.reuse:
        command = ["cargo", "+" + args.toolchain, "rustdoc", "--locked", "--lib",
                   "--manifest-path", str(manifest), "--target-dir", str(args.target_dir)]
        if args.offline:
            command.append("--offline")
        if CRATES[crate]:
            command.extend(["--features", CRATES[crate]])
        subprocess.run(command + ["--", "-Z", "unstable-options", "--output-format", "json"],
                       check=True, cwd=args.root, stdout=sys.stderr)
    doc = json.loads((args.target_dir / "doc" / (name + ".json")).read_bytes())
    if doc["includes_private"] or doc["index"][str(doc["root"])]["name"] != name:
        raise ValueError(f"Unexpected rustdoc input for {name}")
    return doc


def operations(root, crate, doc):
    """Include local free functions, inherent methods and trait declarations once."""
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
        elif "function" in body and key in paths and key not in associated:
            kind, owner, items = "free", key, [key]
        else:
            continue
        if owner not in paths or paths[owner]["crate_id"] != 0:
            continue
        for mid in items:
            method = index[str(mid)]
            fn = method["inner"].get("function")
            if not fn or (kind != "trait" and method["visibility"] != "public"):
                continue
            path = list(paths[owner]["path"])
            if kind != "free":
                path.append(method["name"])
            span = method["span"]
            file, begin, end = None, None, None
            if span:
                location = (workspace / span["filename"]).resolve()
                if location.is_relative_to(root):
                    file = str(location.relative_to(root))
                    begin, end = span["begin"][0], span["end"][0]
            yield dict(crate=crate, kind=kind, operation="::".join(path),
                       review=queue(crate, path), file=file, begin=begin, end=end,
                       has_body=fn["has_body"])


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
    parser.add_argument("--toolchain", default="nightly-2026-08-20")
    parser.add_argument("--target-dir", type=Path, required=True)
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--reuse", action="store_true", help="read existing rustdoc JSON")
    parser.add_argument("--crate", choices=CRATES, action="append", help="repeat to limit scope")
    parser.add_argument("--coverage", action="append", default=[], metavar="LANGUAGE=LLVM_JSON")
    parser.add_argument("--library", type=Path, help="probe a trusted SDK library through Python")
    args = parser.parse_args()
    args.root = args.root.resolve()
    args.target_dir = args.target_dir.resolve()
    domains = None
    if args.library:
        sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "bindings/python"))
        from streaming_sdk import SDK
        domains = sorted(SDK(args.library.resolve()).domains())
    reports = {}
    for item in args.coverage:
        name, sep, file = item.partition("=")
        if not name or not sep or name in reports:
            parser.error("Specify each --coverage as a unique LANGUAGE=LLVM_JSON")
        reports[name] = executed(args.root, Path(file))
    rows, metadata = [], {}
    for crate in args.crate or CRATES:
        if crate in metadata:
            parser.error(f"Duplicate crate {crate}")
        doc = read_doc(args, crate)
        metadata[crate] = dict(target=doc["target"]["triple"], version=doc["crate_version"],
                               features=CRATES[crate], format=doc["format_version"])
        rows.extend(operations(args.root, crate, doc))
    rows.sort(key=lambda r: (r["operation"], r["file"] or "", r["begin"] or 0))
    for row in rows:
        row["span_hits"] = sorted(name for name, files in reports.items()
                                  if row["has_body"] and row["file"] and
                                  any(row["begin"] <= line <= row["end"]
                                      for line in files.get(row["file"], ())))
    queues = Counter(r["review"] for r in rows)
    missing = None if domains is None else sorted(set(queues) - set(domains) - {"unassigned"})
    json.dump(dict(crates=metadata, reports=sorted(reports), domains=domains,
                   missing_review_domains=missing,
                   counts=Counter(r["kind"] for r in rows),
                   review_queues=queues,
                   operations=rows), sys.stdout, indent=2)
    print()


if __name__ == "__main__":
    main()
