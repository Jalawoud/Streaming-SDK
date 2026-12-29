#!/usr/bin/env python3
"""Check every SDK entry against the reviewed sandbox ledger and optionally emit a matrix."""
import argparse
from pathlib import Path
import sys

from sandbox_check.abi import SOURCES, abi_entries, catalog, native_entries, rust_entries
from sandbox_check.operations import abi_selectors, wire_entries
from sandbox_check.review import conformance, index, observations, report, review_rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="verify without writing (default)")
    parser.add_argument("--inventory", action="append", type=Path, default=[],
                        help="fresh abi/tools/inventory.py JSON (repeat for additional targets)")
    parser.add_argument("--tsuki", type=Path, help="check this Tsuki launcher and update channels")
    parser.add_argument("--amaterasu", type=Path, help="check these Amaterasu update channels")
    parser.add_argument("--observations", type=Path, help="reviewed test ledger with pinned run logs")
    parser.add_argument("--linux-methods", type=Path,
                        help="complete method report from ABI qualification, for context only")
    parser.add_argument("--windows-methods", type=Path,
                        help="Windows ABI method report with explicit zero counts for omitted controls")
    parser.add_argument("--out-dir", type=Path, help="write TSV, Markdown and offline HTML reports")
    args = parser.parse_args()
    for name in ("Tsuki", "Amaterasu"):
        if path := getattr(args, name.lower()):
            SOURCES[name] = path.resolve(strict=True)
    contracts = catalog.read_contracts()
    entries = index([
        *abi_entries(contracts), *rust_entries(contracts, args.inventory),
        *native_entries(), *abi_selectors(contracts), *wire_entries()
    ])
    rows = review_rows(entries)
    if args.linux_methods:
        conformance(rows, args.linux_methods)
    if args.windows_methods:
        conformance(rows, args.windows_methods, platform="windows")
    results = observations(rows, args.observations) if args.observations else {}
    if not args.inventory:
        print("Rust mapping check only. Pass --inventory to compare fresh rustdoc declarations.")
    report(rows, args.out_dir, results, args.observations)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, OSError) as error:
        sys.exit(f"sandbox coverage: {error}")
