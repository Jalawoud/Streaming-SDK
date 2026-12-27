"""Verify Linux conformance profiles against one trusted instrumented SDK."""

import argparse
import csv
from hashlib import sha256, file_digest
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory

from entries import Matcher


LANGUAGES = ("c", "cpp", "rust", "java", "kotlin", "python", "go", "csharp", "swift", "objc")
SUITES = ("suite", "portable", "peers", "hdr")


def output(*args):
    return subprocess.check_output(args, text=True, env=dict(os.environ, LC_ALL="C"))


def digest(path):
    with path.open("rb") as stream:
        return file_digest(stream, sha256).hexdigest()


def table(path, header, rows):
    with path.open("w", encoding="utf-8", newline="") as stream:
        writer = csv.writer(stream, delimiter="\t", lineterminator="\n")
        writer.writerow(header)
        writer.writerows(rows)


def raw_profile(path):
    metadata = output("llvm-profdata", "show", "--binary-ids", "--counts",
                      "--function=streaming_call_v1", path)
    ids = metadata.partition("Binary IDs:")[2].split()
    if len(ids) != 1:
        raise ValueError(f"Expected exactly one build ID in {path}, got {ids}")
    counts = function_counts(metadata)
    return ids[0], counts.get("streaming_call_v1", 0)


def raw_profiles(root, lang, stages, build_id, manifest, dispatches):
    inputs = []
    for stage in stages:
        profiles = sorted((root / lang / stage).glob("*.profraw"))
        if not profiles:
            raise ValueError(f"Missing {lang}/{stage} profiles")
        total = 0
        for path in profiles:
            identity, count = raw_profile(path)
            if identity != build_id:
                raise ValueError(f"Profile belongs to a different binary: {path}")
            manifest[str(path.relative_to(root))] = digest(path)
            total += count
        if total <= 0:
            raise ValueError(f"No SDK dispatches in {lang}/{stage}")
        dispatches.append([lang, stage, len(profiles), total])
        inputs.extend(profiles)
    return inputs


def function_counts(text):
    records = re.findall(
        r"(?m)^  ([^\n]+):\n    Hash: [^\n]+\n    Counters: \d+\n    Function count: (\d+)", text
    )
    return {name: int(count) for name, count in records if int(count) > 0}


def counters(profile, raw):
    subprocess.run(["llvm-profdata", "merge", "-sparse", *raw, "-o", profile], check=True)
    text = output("llvm-profdata", "show", "--all-functions", "--counts", profile)
    return function_counts(text)


def export(library, profile, path, hits):
    command = ["llvm-cov", "export", "--skip-expansions", "--skip-branches",
               "--instr-profile=" + str(profile), library]
    with path.open("wb") as stream:
        subprocess.run(command, check=True, stdout=stream)
    unit, = json.loads(path.read_bytes())["data"]
    measured = {f["name"]: f["count"] for f in unit["functions"] if f["count"] > 0}
    if hits != measured:
        raise ValueError(f"llvm-profdata and llvm-cov function counts disagree for {profile}")


def inventory(args, reports, scratch):
    # The domain probe runs in a separate process, outside all language profiles.
    command = [
        sys.executable, "-B", args.root / "abi/tools/inventory.py", "--root", args.root,
        "--target-dir", args.target_dir, "--reuse", "--modules", "--offline",
        "--library", args.library,
    ]
    if args.require_all_domains:
        command.append("--require-all")
    for lang, path in reports.items():
        command.extend(["--coverage", f"{lang}={path}"])
    env = dict(os.environ, LLVM_PROFILE_FILE=str(scratch / "probe-%p-%m.profraw"))
    return json.loads(subprocess.check_output(command, env=env))


def verify(args, scratch):
    binary = digest(args.library)
    match = re.search(r"Build ID: (\w+)", output("readelf", "-n", args.library))
    if not match:
        raise ValueError("SDK library needs an ELF build ID")
    build_id = match[1]
    symbols = output("nm", "-D", "--defined-only", args.library)
    exports = sorted(re.findall(r"(?m)^\w+ T (streaming_\w+)$", symbols))
    reports, manifest, calls = {}, {}, {}
    dispatches = []
    phases = {lang: SUITES for lang in LANGUAGES}
    phases["mixed"] = ("logs",)
    for lang, stages in phases.items():
        raw = raw_profiles(args.profiles, lang, stages, build_id, manifest, dispatches)
        profile = args.output / (lang + ".profdata")
        hits = counters(profile, raw)
        if hits.get("streaming_call_v1") != sum(row[3] for row in dispatches if row[0] == lang):
            raise ValueError(f"Raw and merged dispatch counts disagree for {lang}")
        calls[lang] = [hits.get(name, 0) for name in exports]
        if lang == "mixed":
            continue
        reports[lang] = scratch / (lang + ".json")
        export(args.library, profile, reports[lang], hits)
        print(f"{lang}: {len(raw)} profiles, {hits['streaming_call_v1']} ABI calls", flush=True)

    result = inventory(args, reports, scratch)
    matcher = Matcher(args.root, result)
    domains = sorted(matcher.domains)
    dispatch = {}
    for lang, report in reports.items():
        functions = json.loads(report.read_bytes())["data"][0]["functions"]
        dispatch[lang] = matcher.add(lang, functions)
    if binary != digest(args.library):
        raise ValueError("SDK changed while processing profiles")
    result["library_sha256"] = binary
    result["build_id"] = build_id
    result["profile_sha256"] = manifest
    rows = result["operations"]
    summary = []
    for lang in LANGUAGES:
        summary.append([lang, len(dispatch[lang]), sum(n > 0 for n in calls[lang]),
                        sum(lang in row["entry_counts"] for row in rows),
                        sum(lang in row["span_hits"] for row in rows)])
    table(args.output / "summary.tsv",
          ["language", "domains", "abi_exports", "function_entries", "span_hits"], summary)
    table(args.output / "stages.tsv", ["language", "stage", "profiles", "abi_calls"], dispatches)
    table(args.output / "exports.tsv", ["language", *exports],
          [[lang, *counts] for lang, counts in calls.items()])
    table(args.output / "domains.tsv", ["domain", *LANGUAGES],
          [[d, *[dispatch[lang][d] for lang in LANGUAGES]] for d in domains])
    with (args.output / "inventory.json").open("w", encoding="utf-8") as stream:
        json.dump(result, stream, indent=2)
        stream.write("\n")
    any_hit = sum(bool(r["entry_counts"]) for r in rows)
    every = sum(len(r["entry_counts"]) == len(LANGUAGES) for r in rows)
    body_count = sum(r["has_body"] for r in rows)
    print(f"{len(rows)} declarations, {body_count} with bodies, "
          f"{any_hit} entered by any language, {every} by every language")
    print(f"SDK SHA-256 {binary}, build ID {build_id}")
    if args.require_all_domains:
        contracts = {path.stem for path in (args.root / "abi/contracts").glob("*.tsv")}
        if contracts != set(domains):
            raise ValueError(f"Library/catalog domain mismatch: {contracts ^ set(domains)}")
        missing = {lang: sorted(set(domains) - set(entries)) for lang, entries in dispatch.items()
                   if set(domains) != set(entries)}
        if not domains or missing:
            raise ValueError(f"Missing domain dispatch evidence: {missing}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[3])
    parser.add_argument("--library", type=Path, required=True)
    parser.add_argument("--target-dir", type=Path, required=True, help="Existing inventory rustdoc target")
    parser.add_argument("--profiles", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True, help="New report directory")
    parser.add_argument("--require-all-domains", action="store_true")
    args = parser.parse_args()
    args.root = args.root.resolve()
    args.output.mkdir()
    with TemporaryDirectory(dir=args.output.resolve()) as scratch:
        verify(args, Path(scratch))


if __name__ == "__main__":
    main()
