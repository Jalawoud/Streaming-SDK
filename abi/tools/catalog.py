#!/usr/bin/env python3
"""Generate the C operation names and reference, checking Rust route mappings."""
import argparse
from collections import Counter
from html import escape
import json
from pathlib import Path
import re
from typing import NamedTuple

ROOT = Path(__file__).resolve().parents[1]
KINDS = {"json", "bytes", "empty", "mixed", "text"}
STRATEGIES = {"direct", "adapter", "callback", "data", "lifecycle", "owner", "gap"}
DOMAIN = re.compile(r"[a-z][a-z0-9_]*")
NAME = r"[a-z0-9_]+(?:[./-][a-z0-9_]+)*"
METHOD = re.compile(rf"@open|@share\.{NAME}|{NAME}(?:[./]\*)?")
CRATE = re.compile(r"[\w-]+(?:/[\w-]+)*")
SYMBOL = re.compile(r"[a-zA-Z_]\w*(?:::[a-zA-Z_]\w*)+")


class Contract(NamedTuple):
    method: str
    request: str
    reply: str
    description: str


def tables(directory):
    paths = sorted(directory.glob("*.tsv"))
    if not paths:
        raise ValueError(f"{directory} has no TSV files")
    for path in paths:
        if not DOMAIN.fullmatch(path.stem):
            raise ValueError(f"{path} has an invalid domain name")
        yield path


def rows(path, size):
    lines = path.read_text(encoding="utf-8").splitlines()
    if not lines:
        raise ValueError(f"{path} is empty")
    for number, line in enumerate(lines, 1):
        location = f"{path}:{number}"
        fields = line.split("\t")
        if len(fields) != size or not all(s and s.strip() == s and s.isprintable() for s in fields):
            raise ValueError(f"{location}: expected {size} nonempty, trimmed, tab-separated fields")
        yield location, fields


def constant(domain, method):
    """Return a C identifier and the exact wire string, omitting wildcard markers."""
    if method == "@open":
        return "STREAMING_DOMAIN_" + domain.upper(), domain
    if method.startswith("@share."):
        category, value = "SHARE", method.removeprefix("@share.")
    elif method.endswith("*"):
        category, value = "PREFIX", method[:-1]
    else:
        category, value = "METHOD", method
    suffix = re.sub(r"[./-]", "_", value.rstrip("./")).upper()
    return f"STREAMING_{category}_{domain.upper()}_{suffix}", value


def read_contracts(root=ROOT):
    """Read the operation catalog in deterministic domain and declaration order."""
    contracts = {}
    identifiers = {}
    for path in tables(root / "contracts"):
        domain = path.stem
        group = contracts[domain] = []
        for location, fields in rows(path, 4):
            row = Contract(*fields)
            if not group and row.method != "@open":
                raise ValueError(f"{location}: @open must be the first contract")
            if not METHOD.fullmatch(row.method):
                raise ValueError(f"{location}: invalid operation {row.method!r}")
            if row.request not in KINDS or row.reply not in KINDS:
                raise ValueError(f"{location}: invalid formats {row.request!r}, {row.reply!r}")
            if row.method == "@open" and row.reply != "empty":
                raise ValueError(f"{location}: @open has no reply bytes")
            if row.method.startswith("@share.") and (row.request, row.reply) != ("empty", "empty"):
                raise ValueError(f"{location}: @share requires empty request and reply")
            name, _ = constant(domain, row.method)
            if name in identifiers:
                first = identifiers[name]
                raise ValueError(f"{location}: duplicate or colliding {name}, first at {first}")
            identifiers[name] = location
            group.append(row)
    return contracts


class Mapping(NamedTuple):
    location: str
    strategy: str
    route: str
    notes: str


def platform(triple):
    for target, label in (("android", "android"), ("windows", "windows"),
                          ("darwin", "macos"), ("linux", "linux")):
        if target in triple:
            return label
    return triple


def read_mapping_files(contracts, strict, paths, *, constants=False):
    routes = {f"{d}.{row.method}" for d, group in contracts.items() for row in group}
    routes.update(f"{d}.@close" for d in contracts)
    prefixes = tuple(r[:-1] for r in routes if r.endswith("*"))
    mappings, counts, issues = {}, Counter(), []
    for path in paths:
        if not constants and path.stem not in contracts:
            issues.append(f"{path}: missing contracts for {path.stem}")
        for location, fields in rows(path, 5):
            crate, symbol, strategy, route, notes = fields
            key = (crate, symbol)
            if not CRATE.fullmatch(crate) or not SYMBOL.fullmatch(symbol):
                issues.append(f"{location}: invalid Rust entry {crate} {symbol}")
            if key in mappings:
                issues.append(f"{location}: duplicate {symbol}, first at {mappings[key].location}")
            mappings[key] = Mapping(location, strategy, route, notes)
            counts[strategy] += 1
            if strategy not in STRATEGIES:
                issues.append(f"{location}: unknown mapping strategy {strategy!r}")
            elif strategy == "gap":
                if route != "-":
                    issues.append(f"{location}: a gap must use '-' as the route")
                if strict:
                    issues.append(f"{location}: unmapped {symbol}")
            elif route not in routes:
                # A concrete route can use a dynamic method, e.g. network.send.1.
                if not any(route.startswith(p) and re.fullmatch(r"[\w-][\w./:-]*", route[len(p):])
                           for p in prefixes):
                    issues.append(f"{location}: unknown route {route!r} for {symbol}")
    if issues:
        raise ValueError("\n".join(issues))
    return mappings, counts


def read_parity(contracts, strict, root=ROOT):
    return read_mapping_files(contracts, strict, tables(root / "parity"))


def value_mappings(contracts, strict, root=ROOT):
    return {path.stem: read_mapping_files(contracts, strict, [path], constants=True)[0]
            for path in tables(root / "parity/constants")}


def target_mappings(contracts, strict, root=ROOT):
    base = root / "parity/targets"
    if not base.is_dir():
        return {}
    for directory in sorted((root / "parity/types").glob("*")):
        if directory.is_dir():
            read_mapping_files(contracts, strict, tables(directory))
    return {directory.name: read_mapping_files(contracts, strict, tables(directory))[0]
            for directory in sorted(base.iterdir()) if directory.is_dir()}


def check_inventory(paths, mappings, contracts, supplements, values):
    expected = set()
    seen = {}
    value_keys = {}
    # Each supplemental list is relative to the Linux baseline. Some paths
    # (such as the scheduler fallback) are common to multiple targets.
    target_symbols = set()
    declarations = 0
    issues = []
    for path in paths:
        try:
            data = json.loads(path.read_bytes())
        except json.JSONDecodeError as error:
            raise ValueError(f"{path}: {error}") from error
        operations = data.get("operations") if isinstance(data, dict) else None
        if not isinstance(operations, list) or not operations:
            raise ValueError(f"{path}: expected a nonempty inventory.py operations list")
        domains = data.get("domains")
        if domains is not None:
            if not isinstance(domains, list) or not all(isinstance(d, str) for d in domains):
                raise ValueError(f"{path}: invalid inventory domains")
            missing = sorted(set(domains) - contracts.keys())
            if missing:
                issues.append(f"{path}: domains without contracts {', '.join(missing)}")
        metadata = data.get("crates")
        if not isinstance(metadata, dict) or not metadata:
            raise ValueError(f"{path}: expected crate target metadata")
        targets = {}
        for crate, info in metadata.items():
            if not isinstance(info, dict) or not isinstance(info.get("target"), str) or not info["target"]:
                raise ValueError(f"{path}: missing target for {crate}")
            targets[crate] = platform(info["target"])
        for index, item in enumerate(operations):
            if not isinstance(item, dict) or not all(isinstance(item.get(k), str) and item[k]
                                                     for k in ("crate", "operation")):
                raise ValueError(f"{path}: invalid operations[{index}]")
            # Distinct Rust implementations can have the same public path.
            key = (item["crate"], item["operation"])
            if key[0] not in targets:
                raise ValueError(f"{path}: missing crate metadata for {key[0]}")
            target = targets[key[0]]
            expected.add(key)
            seen.setdefault(target, set()).add(key)
            allowed = supplements.get(target, {})
            if key not in mappings and key not in allowed:
                issues.append(f"Missing {target} mapping for {key[0]} {key[1]}")
            if key in allowed:
                target_symbols.add(key)
            declarations += 1
        if not isinstance(data.get("values"), list):
            raise ValueError(f"{path}: expected an inventory.py values list")
        for target in set(targets.values()):
            value_keys.setdefault(target, set())
        for index, item in enumerate(data["values"]):
            if not isinstance(item, dict) or not all(isinstance(item.get(k), str) and item[k]
                                                     for k in ("crate", "symbol")):
                raise ValueError(f"{path}: invalid values[{index}]")
            key = (item["crate"], item["symbol"])
            if key[0] not in targets:
                raise ValueError(f"{path}: missing crate metadata for {key[0]}")
            target = targets[key[0]]
            value_keys.setdefault(target, set()).add(key)
            if key not in values["public"] and key not in values.get(target, {}):
                issues.append(f"Missing {target} constant route for {key[0]} {key[1]}")
    for target, symbols in seen.items():
        required = mappings if target == "linux" else supplements.get(target, {})
        issues.extend(f"{required[c, s].location}: absent from {target} inventory {c} {s}"
                      for c, s in sorted(required.keys() - symbols))
    for target, symbols in value_keys.items():
        required = values["public"] if target == "linux" else values.get(target, {})
        issues.extend(f"{required[c, s].location}: absent from {target} values {c} {s}"
                      for c, s in sorted(required.keys() - symbols))
    if issues:
        raise ValueError("\n".join(issues))
    print(f"Matched {declarations} inventory declarations to {len(expected)} distinct symbols "
          f"including {len(target_symbols)} platform additions.")


def header(contracts):
    yield "/* Generated by abi/tools/catalog.py from the TSV files in abi/contracts/. */"
    yield "#ifndef STREAMING_SDK_CATALOG_H"
    yield "#define STREAMING_SDK_CATALOG_H"
    yield ""
    yield "/* Domain and method strings omit the terminating NUL on the wire."
    yield " * Append a suffix to STREAMING_PREFIX_* before calling."
    yield " * Pass STREAMING_SHARE_* only to streaming_share_v1. */"
    for domain, group in contracts.items():
        yield ""
        for row in group:
            name, value = constant(domain, row.method)
            yield f'#define {name} "{value}"'
    yield ""
    yield "#endif"


def reference(contracts, root=ROOT):
    methods = [row.method for group in contracts.values() for row in group]
    prefixes = sum(m.endswith("*") for m in methods)
    shares = sum(m.startswith("@share.") for m in methods)
    fixed = len(methods) - len(contracts) - prefixes - shares
    yield "<!-- Generated by abi/tools/catalog.py. Edit abi/contracts/*.tsv. -->"
    yield "# Streaming SDK operation catalog"
    yield ""
    yield f"The {len(contracts)} domains define {fixed:,} fixed method names,"
    yield f"{prefixes} dynamic method prefixes and {shares} service exports."
    yield ""
    yield "Include [streaming_catalog.h](include/streaming_catalog.h) for C string constants."
    yield "Each binding passes the same domain and local method names to the"
    yield "[C API](include/streaming_sdk.h). Discover available domains with `bridge.domains`."
    yield "Call `bridge.catalog` with a domain name to read its contract table from the linked library."
    yield "Build features, platform support, grants and endpoint state determine availability."
    yield ""
    yield "Use the domain string with `streaming_open_v1` or `streaming_open_shared_v1`."
    yield "The `@open` row describes the configuration. An empty configuration selects `{}`."
    yield "Use `@share.NAME` rows with `streaming_share_v1` and the export name `NAME`."
    yield "Pass all other methods to `streaming_call_v1`. Replace a trailing `*` with"
    yield "the required suffix. C prefix constants include the separator. For a C literal,"
    yield "use `sizeof(literal) - 1` as the byte count to exclude the terminating NUL."
    yield "Release each endpoint with `streaming_close_v1` after any domain-specific cleanup."
    yield ""
    yield "Request and successful reply formats use `json` for UTF-8 JSON, `text` for"
    yield "UTF-8 text, `bytes` for binary data, `empty` for zero bytes and `mixed` for"
    yield "domain-specific formats. Check the operation result as well as the C status."
    yield ""
    yield "For lifetime and callback rules, see [endpoints](include/streaming.h),"
    yield "[native resources and scoped services](include/streaming_resources.h),"
    yield "[shared services](include/streaming_shared.h), [presentation](include/streaming_present.h)"
    yield "and [Windows launch](include/streaming_application.h)."
    yield ""
    yield "The [Rust mappings](parity/) identify representative routes. To check names"
    yield "and formats against a fresh [inventory](inventory.md) including product modules,"
    yield "run these commands from the SDK root."
    yield ""
    yield "```sh"
    yield "python3 abi/tools/inventory.py --modules --target-dir target/inventory > inventory.json"
    yield "python3 abi/tools/catalog.py --strict --check --inventory inventory.json"
    yield "```"
    yield ""
    yield "Repeat `--inventory` to compare additional targets against their [platform mappings](parity/targets/)."
    yield "After editing the contracts run `python3 abi/tools/catalog.py` and"
    yield "`python3 abi/tools/binding_catalog.py` to regenerate this page and the language constants."
    yield "Verify behavior with the binding and domain tests."
    yield ""
    yield " · ".join(f"[{domain}](#{domain})" for domain in contracts)
    for domain, group in contracts.items():
        yield ""
        yield f"## {domain}"
        yield ""
        links = [f"[Contracts](contracts/{domain}.tsv)"]
        if (root / f"{domain}.md").is_file():
            links.insert(0, f"[Usage]({domain}.md)")
        if (root / f"parity/{domain}.tsv").is_file():
            links.append(f"[Rust mappings](parity/{domain}.tsv)")
        yield " · ".join(links)
        yield ""
        yield "| Operation | Request | Reply | Description | C constant |"
        yield "| --- | --- | --- | --- | --- |"
        for row in group:
            name, _ = constant(domain, row.method)
            description = escape(row.description, quote=False).replace("|", r"\|")
            yield f"| `{row.method}` | {row.request} | {row.reply} | {description} | `{name}` |"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="fail if generated files differ")
    parser.add_argument("--strict", action="store_true", help="reject explicit gaps in the mapping")
    parser.add_argument("--inventory", action="append", type=Path, metavar="FILE",
                        help="require the exact symbol set from inventory.py (repeat for a union)")
    args = parser.parse_args()
    try:
        contracts = read_contracts()
        mappings, counts = read_parity(contracts, args.strict)
        supplements = target_mappings(contracts, args.strict)
        values = value_mappings(contracts, args.strict)
        if args.inventory:
            check_inventory(args.inventory, mappings, contracts, supplements, values)
        outputs = {
            ROOT / "include/streaming_catalog.h": header(contracts),
            ROOT / "catalog.md": reference(contracts),
        }
        stale = []
        for path, lines in outputs.items():
            data = "".join(line + "\n" for line in lines).encode("utf-8")
            if path.is_file() and path.read_bytes() == data:
                continue
            if args.check:
                stale.append(str(path))
            else:
                path.write_bytes(data)
        if stale:
            raise ValueError(f"Run python3 abi/tools/catalog.py to regenerate {', '.join(stale)}")
        print(f"{len(contracts)} domains, {sum(map(len, contracts.values()))} contracts, "
              f"{len(mappings)} baseline Rust symbols, {sum(map(len, supplements.values()))} platform "
              f"mappings, {sum(map(len, values.values()))} values, {counts['owner']} Rust owner "
              f"operations without standalone ABI dispatch, {counts['gap']} unmapped operations.")
    except (OSError, ValueError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
