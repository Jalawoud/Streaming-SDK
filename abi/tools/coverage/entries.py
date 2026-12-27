"""Match an LLVM function record to one public Rust declaration."""

from collections import Counter
from functools import lru_cache
from pathlib import Path
import os
import re
import subprocess


def demangle(symbols):
    """Use LLVM's Rust v0 demangler. Keep the raw names for profile lookups."""
    unique = sorted(set(symbols))
    if not unique:
        return {}
    names = subprocess.check_output(
        ["llvm-cxxfilt"], input="\n".join(unique) + "\n", text=True
    ).splitlines()
    return dict(zip(unique, names, strict=True))


@lru_cache(maxsize=None)
def normalized(name):
    """Remove generic arguments and resolve inherent or default trait owners.

    For <T as Trait>::method, match only the trait name. The file and start
    line must still match the trait's own body. Closures are never owners.
    """
    depth = 0
    owner = name.startswith("<")
    parts = []
    start = 1 if owner else 0
    for i, char in enumerate(name):
        if char == "<":
            depth += 1
        elif char == ">" and name[i - 1] != "-":
            depth -= 1
            if depth < 0:
                return None
            if owner and not depth:
                if not name[i + 1:].startswith("::"):
                    return None
                owner = False
        elif owner and depth == 1 and name.startswith(" as ", i):
            parts.clear()
            start = i + 4
        elif i >= start and depth == int(owner):
            parts.append(char)
    result = "".join(parts).removesuffix("::")
    if not depth and re.fullmatch(r"\w+(?:::\w+)*", result):
        return result
    return None


def source_line(lines, row):
    """Local macro output can start at the definition, outside the invocation."""
    line = row["begin"]
    if not 0 < line <= row["end"] <= len(lines):
        raise ValueError(f"Stale source span for {row['operation']}")
    invocation = re.match(r"\s*(\w+)!\s*\{", lines[line - 1])
    if not invocation:
        name = re.escape(row["operation"].split("::")[-1])
        signature = " ".join(lines[line - 1:min(line + 2, row["end"])])
        if not re.search(r"\bfn\s+" + name + r"\b", signature):
            raise ValueError(f"Source moved since rustdoc for {row['operation']}")
        return line
    definition = re.compile(r"\s*macro_rules!\s+" + invocation[1] + r"\s*\{")
    starts = [i for i in range(line - 1) if definition.match(lines[i])]
    if len(starts) != 1:
        return line
    method = row["operation"].split("::")[-1]
    signature = re.compile(r"\bfn\s+" + method + r"\s*\(")
    matches = []
    for i in range(starts[0] + 1, line - 1):
        if lines[i] == "}":
            break
        if signature.search(lines[i]):
            matches.append(i + 1)
    return matches[0] if len(matches) == 1 else line


def index_declarations(root, rows):
    """Full path, source and line disambiguate reused files and overloads."""
    index = {}
    sources = {}
    for row in rows:
        row.update(entry_line=None, llvm_records=0, entry_counts={})
        if not row["has_body"] or not row["file"]:
            continue
        file = row["file"]
        if file not in sources:
            sources[file] = (root / file).read_text(encoding="utf-8").splitlines()
        lines = sources[file]
        line = source_line(lines, row)
        row["entry_line"] = line
        names = [row["operation"]]
        # Unmangled exports use the plain C name in both LLVM tools.
        if row["kind"] == "free" and 'extern "C" fn ' in lines[line - 1]:
            names.append(row["operation"].split("::")[-1])
        for name in names:
            key = file, line, name
            if key in index:
                raise ValueError(f"Ambiguous declaration {key}")
            index[key] = row
    return index


@lru_cache(maxsize=None)
def canonical(root, filename):
    # #[path] can point at a file compiled under multiple crate names.
    path = Path(os.path.normpath(root / filename))
    return str(path.relative_to(root)) if path.is_relative_to(root) else None


class Matcher:
    """Collect positive function-entry counts independently for each language."""

    def __init__(self, root, inventory):
        self.root = root
        self.index = index_declarations(root, inventory["operations"])
        self.domains = set(inventory["domains"])
        self.names = {}
        self.records = set()

    def add(self, language, functions):
        missing = {fn["name"] for fn in functions} - self.names.keys()
        self.names.update(demangle(missing))
        calls = Counter()
        for fn in functions:
            if not fn["regions"]:
                continue
            line, _, _, _, count, fid, _, kind = fn["regions"][0]
            file = canonical(self.root, fn["filenames"][fid])
            if not file or kind != 0:
                continue
            symbol = self.names[fn["name"]]
            key = file, line, normalized(symbol)
            row = self.index.get(key)
            if row is not None:
                identity = key, fn["name"]
                if identity not in self.records:
                    self.records.add(identity)
                    row["llvm_records"] += 1
                if fn["count"] > 0 and count > 0:
                    counts = row["entry_counts"]
                    counts[language] = counts.get(language, 0) + fn["count"]
            if fn["count"] > 0 and file.startswith("abi/src/"):
                match = re.fullmatch(
                    r"<streaming_abi::(\w+)(?:::.*)? as streaming_abi::common::Endpoint>::call",
                    symbol,
                )
                if match:
                    domain = "bridge" if match[1] == "Bridge" else match[1]
                    if domain in self.domains:
                        calls[domain] += fn["count"]
        return calls
