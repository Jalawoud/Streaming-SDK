"""Validate the review ledger and expand it to per-operation records.

Hardware and isolated-worker observations are separate inputs. A successful
static check never promotes a row to verified.
"""
from collections import Counter
from dataclasses import dataclass, fields
import csv
import hashlib
from pathlib import Path
import re

from .abi import ROOT, SOURCES, code_anchor, literal

DOCS = ROOT / "docs/sandbox"
CELLS = tuple(f"{os}_{mode}" for os in ("linux", "windows")
              for mode in ("trusted", "stock", "third_party"))
STATUS = {"M": "missing", "R": "intentionally restricted", "P": "partial", "U": "untested"}
ROLES = {"application", "library", "plugin", "stock", "worker", "data"}
PROOFS = {"isolated worker", "native fixture", "hardware", "packaged application", "live session",
          "simulated fixture", "unit test"}
OBSERVATION_COLUMNS = "operation cell outcome evidence test marker sha256 log effect"
EXTERNAL = {"tsuki": "Tsuki", "amaterasu": "Amaterasu"}


def read_rows(path, columns):
    """Require simple UTF-8 TSV without quoting. Reject blank or shifted fields."""
    header = columns.split()
    lines = path.read_text(encoding="utf-8").splitlines()
    if not lines or lines[0].split("\t") != header:
        raise ValueError(f"{path}: invalid columns, expected {header}")
    for index, line in enumerate(lines[1:], 2):
        if not line or line.startswith("#"):
            continue
        values = line.split("\t")
        if len(values) != len(header) or any(not x or x != x.strip() for x in values):
            raise ValueError(f"{path}:{index}: blank or malformed fields")
        yield f"{path}:{index}", values


def enabled(name):
    return EXTERNAL.get(name.split(".", 1)[0], "") in ("", *SOURCES)


def index(entries):
    result = {}
    for e in entries:
        if e.key in result:
            raise ValueError(f"duplicate source operation {e.key}")
        result[e.key] = e
    return result


def process_routes(rows, all_keys, traces):
    mapping = {}
    for position, (family, trace, names) in rows:
        if trace not in traces:
            raise ValueError(f"{position}: unknown trace {trace}")
        for name in names.split():
            key = family + "/" + name
            if key in mapping:
                raise ValueError(f"{position}: duplicate review of {key}")
            if enabled(family) and key not in all_keys:
                raise ValueError(f"{position}: stale review of {key}")
            mapping[key] = trace
    unused = traces.keys() - set(mapping.values())
    if unused:
        raise ValueError(f"unused trace(s): {sorted(unused)}")
    return mapping


def routes_for(entries, mapping):
    # Every symbol gets its own review, even aliases of a known ABI selector.
    # A local Rust helper and the related endpoint may have different audiences.
    missing = entries.keys() - mapping.keys()
    if missing:
        raise ValueError("missing sandbox disposition:\n  " + "\n  ".join(sorted(missing)))
    return {key: mapping[key] for key in entries}


def anchors(directory):
    found = {}
    for position, (name, path, token, note) in read_rows(directory / "anchors.tsv",
                                                         "id source token stage"):
        if name in found:
            raise ValueError(f"{position}: duplicate anchor {name}")
        if ".." in Path(path).parts or Path(path).is_absolute() or not re.fullmatch(r"[\w./-]+", path):
            raise ValueError(f"{position}: invalid source path")
        external = path.split("/", 1)[0]
        if external in EXTERNAL.values() and external not in SOURCES:
            found[name] = None
            continue
        found[name] = f"{note} [{code_anchor(path, token)}]"
    return found


@dataclass(frozen=True)
class Trace:
    id: str
    role: str
    owner: str
    flow: str
    selection: str
    approval: str
    trusted: str
    worker: str
    handler: str
    grants: str
    result: str
    limits: str
    other: str
    status: str

    def validate(self, position, labels):
        if self.role not in ROLES:
            raise ValueError(f"{position}: unknown audience {self.role}")
        if len(self.status) != len(CELLS) or any(s not in STATUS for s in self.status):
            raise ValueError(f"{position}: require six explicit M, R, P or U statuses")
        if self.role == "application" and self.status[1:3] + self.status[4:6] != "RRRR":
            raise ValueError(f"{position}: application management cannot be a worker grant")
        for field in (self.selection, self.approval, self.trusted, self.worker, self.handler):
            for token in field.split("+"):
                if token not in labels:
                    raise ValueError(f"{position}: missing stage anchor {token}")


def ledger(entries, directory):
    labels = anchors(directory)
    traces = {}
    for position, row in read_rows(directory / "traces.tsv", " ".join(f.name for f in fields(Trace))):
        trace = Trace(*row)
        if trace.id in traces:
            raise ValueError(f"{position}: duplicate trace {trace.id}")
        trace.validate(position, labels)
        traces[trace.id] = trace
    mapping = process_routes(read_rows(directory / "routes.tsv", "family trace operations"), entries, traces)
    routes = routes_for(entries, mapping)
    return labels, {key: traces[route] for key, route in routes.items()}


def platform_status(entry, trace):
    cells = dict(zip(CELLS, (STATUS[x] for x in trace.status), strict=True))
    if entry.platform != "both":
        platform = "linux" if entry.platform == "nonwindows" else entry.platform
        for name in CELLS:
            if not name.startswith(platform + "_"):
                cells[name] = STATUS["R"]
    return cells


def execution_flow(entry, trace):
    """Distinguish a private dispatch from the corresponding linked operation."""
    if entry.family.startswith("external.") or entry.family == "stock.vrr.Op":
        note = "The wire selector is private to the worker route. A trusted provider uses its local implementation."
    elif entry.family.startswith(("tsuki.Worker", "tsuki.request", "tsuki.reply")):
        note = ("The isolated launcher uses a proxy. A linked scene can exercise the corresponding "
                "application call directly. The recorded effect identifies which receiver ran.")
    elif entry.family in {"worker.policy", "worker.grant"}:
        note = "The owner checks this permission when admitting a worker. Linked code has no worker grant to acquire."
    else:
        return trace.flow
    return trace.flow + ". " + note


def review_rows(entries, directory=DOCS):
    labels, assignments = ledger(entries, directory)

    def refs(value):
        stages = []
        for key in value.split("+"):
            if labels[key] is None:
                raise ValueError(f"missing consumer source for {key} in an enabled trace")
            stages.append(labels[key])
        return " → ".join(stages)

    results = {}
    for key, item in sorted(entries.items()):
        trace = assignments[key]
        extra = trace.other
        if item.platform not in ("both", "linux", "windows"):
            extra = f"{item.platform} declaration. {extra}"
        caveat = trace.limits
        if item.strategy == "owner":
            caveat = "Rust owner API. Related ABI operation only, no standalone C dispatch. " + caveat
        result = " ".join(dict.fromkeys(x for x in (item.observation, trace.result) if x))
        results[key] = dict(
            operation=key, family=item.family, audience=trace.role, component=trace.owner,
            flow=execution_flow(item, trace), grants=trace.grants, **platform_status(item, trace),
            other_platforms=extra, result=result, restriction=caveat, declaration=item.declaration,
            signature=item.signature, selection=refs(trace.selection), approval=refs(trace.approval),
            trusted_transport=refs(trace.trusted), worker_transport=refs(trace.worker),
            implementation=" → ".join(filter(None, (item.implementation, refs(trace.handler)))),
            reviewed_path=trace.id, abi_routes=item.routes, strategy=item.strategy,
            evidence="Source only", linux_conformance="", windows_conformance="",
        )
    return results


def conformance(rows, path, *, platform="linux"):
    """Attach complete C ABI call counts. Never promote any execution status."""
    pending = {key for key, row in rows.items()
               if row["family"].startswith("abi.") and not key.endswith(("/@open", "/@close"))}
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    columns = "domain method_or_prefix ok expected_error"
    for position, (domain, method, ok, error) in read_rows(path, columns):
        key = f"abi.{domain}/{method}"
        if key not in pending:
            raise ValueError(f"{position}: unexpected or duplicate conformance entry {key}")
        if not re.fullmatch(r"\d{1,9}", ok) or not re.fullmatch(r"\d{1,9}", error):
            raise ValueError(f"{position}: expected nonnegative call counts")
        pending.remove(key)
        line = position.rsplit(":", 1)[1]
        if int(ok) + int(error) == 0:
            if platform != "windows":
                raise ValueError(f"{position}: expected at least one recorded Linux call")
            summary = "Omitted from the Windows control run."
        else:
            summary = f"{ok} successful C status, {error} expected error per binding."
        rows[key][platform + "_conformance"] = (
            f"{summary} Method report line {line}, SHA-256 {digest}. Call counts alone establish no sandbox effect.")
    if pending:
        raise ValueError("missing conformance entries: " + ", ".join(sorted(pending)))


def observations(rows, path):
    """Pin measured results to exact operations, environments and captured logs."""
    seen = {}
    artifacts = {}
    for position, (key, cell, outcome, kind, anchor, marker, digest, log, effect) in read_rows(
            path, OBSERVATION_COLUMNS):
        if key not in rows or cell not in CELLS or kind not in PROOFS:
            raise ValueError(f"{position}: unknown operation, cell or evidence kind")
        if (key, cell) in seen:
            raise ValueError(f"{position}: duplicate result for {key} {cell}")
        record = rows[key]
        if record[cell] == STATUS["M"] or (record[cell] == STATUS["R"]) != (outcome == STATUS["R"]):
            raise ValueError(f"{position}: review missing or restricted path before changing status")
        if outcome not in {"verified", "partial", STATUS["R"]}:
            raise ValueError(f"{position}: expected a verified, partial or intentionally restricted outcome")
        if outcome == "verified" and record[cell] == STATUS["P"]:
            raise ValueError(f"{position}: a measured subset cannot remove a reviewed limitation")
        if kind == "unit test" and outcome == "verified" and record["audience"] in {"worker", "plugin", "stock"}:
            raise ValueError(f"{position}: a unit test alone is not a worker observation")
        if kind == "native fixture" and not cell.endswith("_trusted"):
            raise ValueError(f"{position}: native execution is not evidence of worker delivery")
        if kind == "isolated worker" and cell.endswith("_trusted"):
            raise ValueError(f"{position}: isolated execution is not evidence of trusted delivery")
        test, token = anchor.split("#", 1)
        if Path(test).is_absolute() or ".." in Path(test).parts or not token or not re.fullmatch(r"[\w./-]+", test):
            raise ValueError(f"{position}: invalid test anchor")
        location = literal(test, token)
        if Path(log).is_absolute() or ".." in Path(log).parts or not re.fullmatch(r"[\w./-]+", log):
            raise ValueError(f"{position}: log must be relative to the observation ledger")
        if log not in artifacts:
            resolved = (path.parent / log).resolve(strict=True)
            if not resolved.is_relative_to(path.parent.resolve()):
                raise ValueError(f"{position}: log is outside the observation directory")
            data = resolved.read_bytes()
            artifacts[log] = (hashlib.sha256(data).hexdigest(), data.decode(errors="replace"))
        actual, output = artifacts[log]
        if actual != digest or marker not in output:
            raise ValueError(f"{position}: stale or incomplete log {log}")
        # These statements describe observations reviewed by the tester. This
        # script validates traceability. It cannot measure an effect from text.
        prefix = "" if record["evidence"] == "Source only" else record["evidence"] + " "
        record["evidence"] = prefix + f"{cell} {kind} [{location}, {log} {digest}] {effect}"
        record[cell] = outcome
        seen[key, cell] = (kind, location, log, digest, marker, effect)
    return seen


def observed_overlap(rows, results, role, platform, deployment):
    """Count evidence for both paths without assuming identical provider images."""
    trusted = platform + "_trusted"
    isolated = platform + "_" + deployment
    direct = worker = both = common = 0
    for operation, record in rows.items():
        if record["audience"] != role:
            continue
        native = results.get((operation, trusted)) if record[trusted] == "verified" else None
        remote = results.get((operation, isolated)) if record[isolated] == "verified" else None
        direct += native is not None
        worker += remote is not None
        if native and remote:
            both += 1
            # Keep evidence kind, effect and individual marker separate.
            common += native[1:4] == remote[1:4]  # source location, log and digest
    return direct, worker, both, common


def partial_totals(rows, results, role, platform, deployment):
    """Separate a measured projection or denial from a source-only limitation."""
    column = platform + "_" + deployment
    selected = (op for op, row in rows.items()
                if row["audience"] == role and row[column] == STATUS["P"])
    counts = Counter((op, column) in results for op in selected)
    return counts[True], counts[False]


def partial_report(line, rows, results):
    line()
    line("## What the partial results cover")
    line()
    line("An observation can document a narrower effect, an alternative interface or a refusal. "
         "Partial results never count as verified. Select a count to inspect the exact limitation "
         "and any recorded effect in the offline explorer.")
    line()
    line("| Audience | System | Isolated path | With observation | Source only |")
    line("|---|---|---|---:|---:|")
    for role in ("plugin", "worker", "stock", "library"):
        deployment = "stock" if role == "stock" else "third_party"
        label = "Stock" if role == "stock" else "Independent"
        for platform, system in (("linux", "Linux"), ("windows", "Windows")):
            counts = partial_totals(rows, results, role, platform, deployment)
            if not any(counts):
                continue
            url = f"sandbox-explorer.html#os={platform}&mode={deployment}&role={role}&status=partial"
            links = (f"[{n}]({url}&evidence={scope})" if n else "0"
                     for n, scope in zip(counts, ("observed", "source")))
            line(f"| {role.capitalize()} | {system} | {label} | " + " | ".join(links) + " |")


def report(rows, out, results=None, ledger_path=None):
    counts = Counter(x["audience"] for x in rows.values())
    print(f"{len(rows)} reviewed operations and declarations ({', '.join(f'{k} {v}' for k,v in sorted(counts.items()))}).")
    mode = " + ".join(["SDK", *sorted(SOURCES)])
    print(f"Inputs: {mode}")
    if not out:
        return
    from .explorer import write_explorer
    out.mkdir(exist_ok=True, parents=True)
    write_explorer(rows, CELLS, results or {}, mode, out, ledger_path)
    with (out / "sandbox-matrix.tsv").open("w", encoding="utf-8", newline="") as target:
        writer = csv.DictWriter(target, fieldnames=next(iter(rows.values())).keys(),
                                delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows.values())
    with (out / "sandbox-summary.md").open("w", encoding="utf-8") as target:
        def line(s=""):
            print(s, file=target)

        line("# Sandbox operation review")
        line()
        line("Open the [offline explorer](sandbox-explorer.html) to compare environments, search by "
             "name or grant, inspect the execution path and export a filtered TSV.")
        line()
        line(f"Scanned {mode}. The table counts declarations and dispatch records, including related "
             "bindings and values. It does not count unique features.")
        line()
        line("Only a captured run tied to the exact operation can mark a cell verified. "
             "Source-only paths retain their reviewed disposition. Stock indicates bundled workers. "
             "Third-party indicates an independently packaged sandboxed provider.")
        if results:
            line()
            line("## Where both paths were observed")
            line()
            line("Each column counts verified rows. Both requires the same operation and platform. "
                 "Same test also requires the same test source location and log digest. "
                 "Those counts alone cannot establish identical plugin bytes or outputs. "
                 "Compare each recorded effect and the fixture hashes before claiming binary parity. "
                 "Worker-only calls such as private channel setup have no direct counterpart.")
            line()
            line("| Audience | System | Isolated path | Trusted | Isolated | Both | Same test |")
            line("|---|---|---|---:|---:|---:|---:|")
            for role in ("worker", "plugin", "stock", "library", "data"):
                if role not in counts:
                    continue
                for platform, system in (("linux", "Linux"), ("windows", "Windows")):
                    for deployment, label in (("third_party", "Independent"), ("stock", "Stock")):
                        values = observed_overlap(rows, results, role, platform, deployment)
                        if deployment == ("stock" if role == "stock" else "third_party") or values[1]:
                            line(f"| {role.capitalize()} | {system} | {label} | " +
                                 " | ".join(map(str, values)) + " |")
            line()
            line("Library observations inside a worker describe local SDK computations. "
                 "They do not confer application permissions or establish a live integration. "
                 "Data rows describe declarations that the host evaluates without running provider code. "
                 "The direct counts repeat when a role includes both isolated paths.")
            partial_report(line, rows, results)
        for role in sorted(counts):
            line()
            line(f"## {role.capitalize()} ({counts[role]})")
            line()
            line("| Environment | Verified | Partial | Missing | Intentionally restricted | Untested |")
            line("|---|---:|---:|---:|---:|---:|")
            for cell in CELLS:
                total = Counter(x[cell] for x in rows.values() if x["audience"] == role)
                values = (str(total[k]) for k in ("verified", STATUS["P"], STATUS["M"], STATUS["R"], STATUS["U"]))
                line("| " + cell.replace("_", " ") + " | " + " | ".join(values) + " |")
        line()
        line("See [the individual rows](sandbox-matrix.tsv) for grants, source locations, optional "
             "capabilities, restrictions and other platforms.")
        line()
        line("## Largest groups awaiting isolated tests")
        line()
        line("These counts include only untested rows. Search the explorer for a group name to see "
             "its declarations and the controls that must be exercised.")
        for role in ("worker", "plugin", "stock", "library"):
            for platform in ("linux", "windows"):
                deployment = "_stock" if role == "stock" else "_third_party"
                pending = Counter(row["reviewed_path"] for row in rows.values()
                                  if row["audience"] == role and row[platform + deployment] == STATUS["U"])
                if pending:
                    label = "stock" if role == "stock" else f"independent {role}"
                    line()
                    line(f"- **{platform.capitalize()} {label}** has {pending.total()} untested rows. "
                         "The largest groups are " +
                         ", ".join(f"{key} ({count})" for key, count in pending.most_common(5)) + ".")
        line()
        line("## Known limits")
        line()
        line("This list groups partial or missing worker paths by their reviewed implementation. "
             "The matrix separately lists intentional restrictions and untested paths.")
        groups = {}
        for row in rows.values():
            if row["audience"] in ("application", "data"):
                continue
            for status in ("missing", "partial"):
                cells = [k for k in CELLS if not k.endswith("_trusted") and row[k] == status]
                if cells:
                    key = row["reviewed_path"], status
                    if key not in groups:
                        groups[key] = (set(), row["restriction"].removeprefix(
                            "Rust owner API. Related ABI operation only, no standalone C dispatch. "))
                    groups[key][0].update(cells)
        for (route, status), (names, note) in sorted(groups.items()):
            line()
            line(f"- **{route}** — {status} ({', '.join(sorted(names))}). {note}")
