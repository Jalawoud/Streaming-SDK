#!/usr/bin/env python3
"""Reconcile the shared Linux suites with all method and service names."""
import argparse
from collections import Counter
from pathlib import Path

import catalog

LANGUAGES = {
    "c": ("C",), "cpp": ("C++",), "rust": ("Rust",), "jvm": ("Java", "Kotlin"),
    "python": ("Python",), "go": ("Go",), "csharp": ("C#",), "apple": ("Swift", "Objective-C"),
}


def classify(contracts, records):
    """Keys are contract rows. A method may have both positive and negative cases."""
    expected = {(domain, item.method) for domain, table in contracts.items()
                for item in table if item.method != "@open"}
    counts = {key: Counter() for key in sorted(expected)}
    for domain, method, status in records:
        if status not in ("ok", "error"):
            raise ValueError(f"invalid outcome {status} for {domain}.{method}")
        key = domain, method
        if key not in expected:
            match = [pair for pair in expected if pair[0] == domain and pair[1].endswith("*")
                     and method.startswith(pair[1][:-1]) and len(method) >= len(pair[1])]
            if len(match) != 1:
                raise ValueError(f"unrecognized call {domain}.{method}")
            key = match[0]
        counts[key][status] += 1
    missing = [f"{d}.{m}" for (d, m), statuses in counts.items() if not statuses]
    if missing:
        raise ValueError(f"missing calls ({len(missing)}): {', '.join(missing)}")
    if {d for d, _ in counts} != contracts.keys():
        raise ValueError("some endpoints have no calls")
    return counts


def read_reports(root, names):
    for suite in ("portable", "peers", "repair"):
        first, *others = [root / f"{name}.{suite}.tsv" for name in names]
        source = first.read_bytes()
        for path in others:
            if path.read_bytes() != source:
                raise ValueError(f"different transcripts in {path} and {first}")
        yield from (row for _, row in catalog.rows(first, 3))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reports", type=Path)
    parser.add_argument("vectors", type=Path)
    parser.add_argument("groups", nargs="+", choices=LANGUAGES)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    names = [name for group in args.groups for name in LANGUAGES[group]]
    contracts = catalog.read_contracts()
    calls = [(d, m, "ok") for _, (d, _, m, _, _) in catalog.rows(args.vectors, 5)]
    calls.extend(read_reports(args.reports, names))
    counts = classify(contracts, calls)
    if args.output:
        with args.output.open("w", encoding="utf-8", newline="") as table:
            print("domain", "method_or_prefix", "ok", "expected_error", sep="\t", file=table)
            for (d, m), outcomes in counts.items():
                print(d, m, outcomes["ok"], outcomes["error"], sep="\t", file=table)
    print(f"Matched outcomes for {', '.join(names)} across {len(contracts)} domains.")
    for shared, label in ((False, "Methods and prefixes"), (True, "Service exports")):
        subset = [v for (_, m), v in counts.items() if m.startswith("@share.") == shared]
        positive = sum(bool(v["ok"]) for v in subset)
        print(f"{label}: {len(subset)} checked, {positive} with a successful C status, "
              f"{len(subset) - positive} with expected errors only.")


if __name__ == "__main__":
    main()
