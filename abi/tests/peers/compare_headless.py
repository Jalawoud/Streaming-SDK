"""Verify two current headless reports and compare observed ABI call outcomes."""

import argparse
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path
import re

from assertion_report import category
from headless_inventory import SUITE, VECTORS, evidence, inventory
from headless_vectors import POSIX_ONLY, REVIEWED, payload


BINDINGS = ["C", "C++", "Rust", "Python"]
TARGETS = {"linux": ("x86_64-unknown-linux-gnu", "libstreaming_abi.so"),
           "windows": ("x86_64-pc-windows-gnu", "streaming_abi.dll")}


def matching_rows(folder):
    files = [(folder / f"{name}.tsv").read_bytes() for name in BINDINGS]
    if len(set(files)) != 1 or not files[0]:
        raise ValueError(f"{folder} must have four identical nonempty reports")
    return [line.split("\t") for line in files[0].decode("utf-8").splitlines()]


def check_vectors(platform, rows, digest):
    data = VECTORS.read_bytes().replace(b"\r\n", b"\n")
    hashes = {sha256(data).hexdigest(), sha256(data.replace(b"\n", b"\r\n")).hexdigest()}
    if digest not in hashes or sha256(data).hexdigest() != REVIEWED:
        raise ValueError(f"{platform} vector file changed")
    expected = data.decode("ascii").splitlines()
    if len(rows) != len(expected):
        raise ValueError(f"{platform} incomplete shared vector replay")
    for index, ((domain, method, location, kind), line) in enumerate(zip(rows, expected), 1):
        name, _, operation, _, reply = line.split("\t")
        reject = platform == "windows" and (name, operation) in POSIX_ONLY
        same = method == operation or (method.endswith("*") and operation.startswith(method[:-1]))
        expected_kind = "error-3" if reject else category(payload(reply))
        if location != f"vectors.tsv:{index}" or domain != name or not same or kind != expected_kind:
            raise ValueError(f"{platform} inconsistent vector {index} for {name}.{operation}")


def verify(folder, platform):
    summary = json.loads((folder / "summary.json").read_text(encoding="utf-8"))
    target, library = TARGETS[platform]
    if (summary["target"] != target or summary["bindings"] != BINDINGS
            or not re.fullmatch("[0-9a-f]{64}", summary["sha256"][library])):
        raise ValueError(f"Unexpected {platform} build or bindings in {folder}")
    events = matching_rows(folder / "reports")
    details = matching_rows(folder / "details")
    if len(events) != len(details):
        raise ValueError(f"Missing assertions in {folder}")
    check_vectors(platform, [row for row in details if row[2].startswith("vectors.tsv:")],
                  summary["vectors_sha256"])
    for key, value in evidence(details).items():
        if summary.get(key) != value:
            raise ValueError(f"{folder} has no matching {key}. Rebuild and rerun on this revision.")

    table = {key: Counter() for key in inventory()}
    sources = {}
    for event, assertion in zip(events, details):
        domain, method, outcome = event
        kind = assertion[3]
        # evidence() already restricted these names to local test sources.
        name, number = assertion[2].split(":")
        if name != VECTORS.name:
            if name not in sources:
                sources[name] = (SUITE / name).read_text(encoding="utf-8").splitlines()
            anchor = ".error(" if outcome == "error" else ".call("
            if anchor not in sources[name][int(number) - 1]:
                raise ValueError(f"{platform} stale assertion reference {assertion[2]}")
        if (event[:2] != assertion[:2] or not kind or outcome not in ("ok", "error")
                or kind.startswith("error-") != (outcome == "error")
                or (outcome == "error" and not re.fullmatch(r"error-[1-9]\d*", kind))):
            raise ValueError(f"{platform} inconsistent result for {domain}.{method} at {assertion[2]}")
        table[domain, method][outcome] += 1

    methods = ["domain\tmethod_or_prefix\tok\texpected_error"]
    for (domain, method), values in sorted(table.items()):
        methods.append(f"{domain}\t{method}\t{values['ok']}\t{values['error']}")
    if methods != (folder / "methods.tsv").read_text(encoding="utf-8").splitlines():
        raise ValueError(f"{platform} counts do not match the method inventory")
    totals = dict(calls=len(events), declared=len(table), covered=sum(bool(v) for v in table.values()),
                  ok=sum(v["ok"] > 0 for v in table.values()), error=sum(v["error"] > 0 for v in table.values()),
                  domains=len({d for (d, _), values in table.items() if values}))
    if totals != summary["per_binding"]:
        raise ValueError(f"{platform} summary differs from observed calls")
    print(f"{target} {summary['sha256'][library]}, {totals['calls']} calls per binding, "
          f"{totals['covered']}/{len(table)} rows exercised, {totals['ok']} with an OK result")
    return table


def compare(linux, windows, out):
    left, right = verify(linux, "linux"), verify(windows, "windows")
    shared = [key for key in left if left[key] and right[key]]
    successful = sum(left[k]["ok"] > 0 and right[k]["ok"] > 0 for k in shared)
    missing = sum(not left[k] and not right[k] for k in left)
    if out:
        with out.open("x", encoding="utf-8", newline="") as stream:
            print("domain", "method_or_prefix", "linux_ok", "linux_expected_error",
                  "windows_ok", "windows_expected_error", sep="\t", file=stream)
            for key in sorted(left):
                print(*key, left[key]["ok"], left[key]["error"], right[key]["ok"],
                      right[key]["error"], sep="\t", file=stream)
    print(f"Both platforms exercised {len(shared)} rows, {successful} with an OK call on each. "
          f"{missing} rows were untested on both.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("linux", type=Path)
    parser.add_argument("windows", type=Path)
    parser.add_argument("--out", type=Path, help="new TSV with per-method counts on both platforms")
    args = parser.parse_args()
    try:
        compare(args.linux, args.windows, args.out)
    except (OSError, KeyError, ValueError, IndexError) as error:
        raise SystemExit(f"Invalid headless comparison: {error}") from error
