#!/usr/bin/env python3
"""Check public C declarations against the Streaming SDK operation catalog."""
import argparse
from collections import Counter, defaultdict
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from typing import NamedTuple

if __package__:
    from .catalog import ROOT, read_contracts, rows
else:
    from catalog import ROOT, read_contracts, rows

# Provider, group-worker and application headers. The common ABI supplies
# the destination. package_sdk.py stages exactly the same include roots.
INCLUDES = ("client/include", "host/portable/include", "host-plugins/capi/include",
            "groups/adapter/include")
# Standalone provider tables outside the four include trees.
MODULE_HEADERS = ("client/qt/launcher_input.h", "modules/client/input/input_policy.h",
                  "modules/client/hud_provider.h", "modules/device-output/desktop_input.h")
PROFILES = {"nonwindows": "-U_WIN32", "windows": "-D_WIN32=1"}
GROUPS = ("functions", "helpers", "callbacks", "callback_types", "exceptions")
# A new exception needs an explicit review here and a matching row explaining why.
EXCEPTIONS = {
    ("functions", "client/include/media_provider.h", "streaming_get_media_v1"): "provider",
    ("callbacks", "client/include/repair_provider.h", "StreamingRepairFrameV1.draw_next"): "retired",
    ("callback_types", "client/include/plugin_api.h", "StreamingGetApiV1"): "provider",
    ("callback_types", "client/include/plugin_api.h", "StreamingBindApisV1"): "provider",
    ("callback_types", "groups/adapter/include/streaming_peer.h", "StreamingPeerQueryV1"): "provider",
    ("functions", "groups/adapter/include/streaming_peer.h", "streaming_peer_query_v1"): "provider",
    ("callbacks", "client/include/stream_provider.h", "StreamingConnectedHostV1.call_connected"): "runtime",
    ("callbacks", "client/include/stream_provider.h", "StreamingConnectedSessionV1.negotiate_connected"): "runtime",
    ("callbacks", "client/include/stream_provider.h", "StreamingTransportPeerV1.read"): "runtime",
    ("callbacks", "client/include/stream_provider.h", "StreamingTransportPeerV1.write"): "runtime",
}
STRATEGIES = {"direct", "adapter", "callback", "lifecycle", "resource"}


class Declaration(NamedTuple):
    group: str
    header: str
    symbol: str
    signature: str


def public_headers(root):
    headers = set(MODULE_HEADERS)
    for directory in INCLUDES:
        discovered = {p.relative_to(root).as_posix() for p in (root / directory).rglob("*.h")}
        if not discovered:
            raise ValueError(f"{directory}: no public C headers")
        headers.update(discovered)
    return headers


def record_id(node):
    """Account for the ElaboratedType wrapper used by some Clang versions."""
    if node["kind"] == "RecordType":
        return node["decl"]["id"]
    for child in node.get("inner", []):
        if found := record_id(child):
            return found
    return None


def declarations(ast, headers, locations=None, constants=None):
    # Clang omits a repeated filename from adjacent source locations. Track
    # *every* top-level declaration, including those in system headers.
    current = ""
    nodes = []
    aliases = {}
    for node in ast["inner"]:
        loc = node.get("loc", {})
        loc = loc.get("expansionLoc", loc)
        if "file" in loc:
            current = Path(loc["file"]).as_posix()
        if current not in headers or node.get("isImplicit"):
            continue
        nodes.append((current, node))
        if node["kind"] == "TypedefDecl" and node["type"]["qualType"].startswith(("struct ", "union ")):
            if key := record_id(node):
                aliases.setdefault(key, node["name"])

    def pointer(decl):
        t = decl["type"]
        return re.search(r"\(\s*\*", t.get("desugaredQualType", t["qualType"]))

    def record(group, header, symbol, decl):
        item = Declaration(group, header, symbol, decl["type"]["qualType"])
        if locations is not None:
            loc = decl["loc"]
            locations[item] = loc.get("expansionLoc", loc)["offset"]
        return item

    for header, node in nodes:
        kind = node["kind"]
        if kind == "EnumDecl" and constants is not None:
            for member in node.get("inner", []):
                if member["kind"] == "EnumConstantDecl":
                    constants[header, member["name"]] = member["loc"]["offset"]
        if kind == "FunctionDecl":
            group = "helpers" if node.get("storageClass") == "static" or node.get("inline") else "functions"
            yield record(group, header, node["name"], node)
        elif kind == "TypedefDecl" and pointer(node):
            yield record("callback_types", header, node["name"], node)
        elif kind == "RecordDecl" and node.get("completeDefinition"):
            owner = aliases.get(node["id"]) or node.get("name")
            for field in node.get("inner", []):
                if field["kind"] == "FieldDecl" and pointer(field):
                    if not owner or not field.get("name"):
                        raise ValueError(f"{header}: unnamed callback requires explicit classification")
                    yield record("callbacks", header, f"{owner}.{field['name']}", field)


def scan_headers(clang, root=ROOT, locations=None, constants=None):
    """Return provider declarations and the common ABI's own calls and callbacks."""
    sdk = root.parent
    headers = public_headers(sdk)
    umbrella = "abi/include/streaming_sdk.h"
    destinations = {p.relative_to(sdk).as_posix() for p in (root / "include").rglob("*.h")}
    source = "".join(f'#include "{path}"\n' for path in [*sorted(headers), umbrella])
    found, common = defaultdict(list), defaultdict(list)
    exports = set()
    for profile, flag in PROFILES.items():
        command = [clang, "-std=c11", "-fsyntax-only", "-fdeclspec", "-Wno-ignored-attributes",
                   flag, "-Xclang", "-ast-dump=json", "-x", "c", "-"]
        result = subprocess.run(command, cwd=sdk, input=source.encode(), capture_output=True)
        if result.returncode:
            raise ValueError(f"Cannot parse {profile} headers\n{result.stderr.decode(errors='replace')}")
        for decl in declarations(json.loads(result.stdout), headers | destinations, locations, constants):
            if decl.header in destinations:
                if decl.group == "functions":
                    exports.add(decl.symbol)
                if profile not in common[decl]:
                    common[decl].append(profile)
            elif profile not in found[decl]:
                found[decl].append(profile)

    def platforms(table):
        return {decl: "both" if len(profiles) == len(PROFILES) else profiles[0]
                for decl, profiles in table.items()}

    return headers, exports, platforms(found), platforms(common)


def scan(clang, root=ROOT):
    return scan_headers(clang, root)[:3]


def check(found, exports, root=ROOT):
    contracts = read_contracts(root)
    routes = exports | {f"{domain}.{op.method}" for domain, group in contracts.items() for op in group}
    expected = {}
    for decl, profile in found.items():
        group = "exceptions" if decl[:3] in EXCEPTIONS else decl.group
        key = (group, decl.header, decl.symbol, profile)
        if key in expected:
            raise ValueError(f"Conflicting signatures for {decl.symbol} in {decl.header}")
        expected[key] = decl

    records, issues, seen = [], [], set()
    directory = root / "parity" / "native-c"
    for path in sorted(directory.glob("*.tsv")):
        if path.stem not in GROUPS:
            issues.append(f"{path}: unknown native mapping group")
            continue
        for location, fields in rows(path, 7):
            header, symbol, profile, signature, strategy, methods, explanation = fields
            key = (path.stem, header, symbol, profile)
            if key in seen:
                issues.append(f"{location}: duplicate {symbol} ({profile})")
            seen.add(key)
            if key not in expected:
                issues.append(f"{location}: stale {symbol} ({profile}) in {header}")
                continue
            decl = expected[key]
            if signature != decl.signature:
                issues.append(f"{location}: {symbol} signature changed to {decl.signature}")
            if path.stem == "exceptions":
                if strategy != EXCEPTIONS[decl[:3]] or methods != "-":
                    issues.append(f"{location}: unexpected exclusion for {symbol}")
                targets = []
            else:
                targets = methods.split(",")
                if strategy not in STRATEGIES:
                    issues.append(f"{location}: invalid strategy {strategy}")
                for route in targets:
                    if route not in routes:
                        issues.append(f"{location}: {symbol} has unknown destination {route!r}")
            records.append({"group": path.stem, "header": header, "symbol": symbol,
                            "platform": profile, "signature": signature, "strategy": strategy,
                            "routes": targets, "note": explanation})
    for key in sorted(expected.keys() - seen):
        group, header, symbol, profile = key
        issues.append(f"Missing {group}.tsv row for {header} {symbol} ({profile}) {expected[key].signature}")
    if issues:
        raise ValueError("\n".join(issues))
    return records


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--clang", default=os.environ.get("CLANG", "clang"), help="Clang executable")
    parser.add_argument("--check", action="store_true", help="check signatures and routes (default)")
    parser.add_argument("--json", action="store_true", help="emit validated mappings and counts")
    args = parser.parse_args()
    try:
        headers, exports, found = scan(args.clang)
        records = check(found, exports)
    except (ValueError, OSError) as error:
        sys.exit(str(error))
    counts = Counter(r["group"] for r in records)
    by_profile = {profile: sum(r["group"] == "functions" and r["platform"] in ("both", profile)
                               for r in records) for profile in PROFILES}
    if args.json:
        json.dump({"headers": sorted(headers), "counts": counts,
                   "application_functions": by_profile, "entries": records}, sys.stdout, indent=2)
        print()
    else:
        print(f"Checked {len(headers)} native headers, {counts['functions']} application functions "
              f"({by_profile['nonwindows']} non-Windows, {by_profile['windows']} Windows), "
              f"{counts['helpers']} helpers, {counts['callbacks']} callback fields, "
              f"{counts['callback_types']} callback typedefs and {counts['exceptions']} exclusions.")


if __name__ == "__main__":
    main()
