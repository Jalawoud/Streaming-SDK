"""Tie headless peer results to the current contracts and assertion sources."""
from hashlib import sha256
from pathlib import Path


SUITE = Path(__file__).resolve().parent
ABI = SUITE.parents[1]
VECTORS = ABI / "tests/vectors.tsv"
DRIVER = ("headless.py", "headless_build.py", "headless_cases.py", "headless_inventory.py",
          "headless_vectors.py", "scenarios.py", "interactive.py", "assertion_report.py",
          "consumer.c", "consumer.cpp", "consumer.rs", "consumer.py",
          "fixture/slots.h", "fixture/slots.c")


def contracts():
    return sorted((ABI / "contracts").glob("*.tsv"))


def inventory():
    return {(p.stem, row.split("\t")[0]) for p in contracts()
            for row in p.read_text(encoding="utf-8").splitlines() if not row.startswith("@open\t")}


def fingerprint(files):
    # Compare text checkouts on both platforms. Keep names and boundaries.
    digest = sha256()
    for path in sorted(files, key=lambda p: p.relative_to(ABI).as_posix()):
        data = path.read_bytes().replace(b"\r\n", b"\n")
        digest.update(path.relative_to(ABI).as_posix().encode() + b"\0")
        digest.update(sha256(data).digest())
    return digest.hexdigest()


def evidence(details):
    # Resolve reported basenames against known source files only.
    sources = {p.name: p for p in SUITE.glob("*.py")}
    sources[VECTORS.name] = VECTORS
    used = {SUITE / name for name in DRIVER}
    lengths = {}
    for _, _, location, _ in details:
        name, number = location.split(":")
        path = sources[name]
        if path not in lengths:
            lengths[path] = len(path.read_text(encoding="utf-8").splitlines())
        if not 1 <= int(number) <= lengths[path]:
            raise ValueError(f"Invalid assertion location {location}")
        used.add(path)
    return dict(contracts_sha256=fingerprint(contracts()), sources_sha256=fingerprint(used))
