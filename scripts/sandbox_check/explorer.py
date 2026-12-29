"""Write a self-contained, offline view of a checked matrix."""
from collections import Counter
from html import escape
import json
from pathlib import Path
from urllib.parse import quote

LABELS = {
    "linux_trusted": "Linux · Trusted",
    "linux_stock": "Linux · Stock worker",
    "linux_third_party": "Linux · Independent worker",
    "windows_trusted": "Windows · Trusted",
    "windows_stock": "Windows · Stock worker",
    "windows_third_party": "Windows · Independent worker",
}
STATES = ("verified", "partial", "missing", "intentionally restricted", "untested")


def log_prefix(out, ledger_path):
    """Keep local machine paths out of shareable reports."""
    if ledger_path is None:
        return None
    sources, report = ledger_path.resolve().parent, out.resolve()
    if report == sources:
        return "./"
    if sources.parent == report:
        return "./" + quote(sources.name) + "/"
    if sources.parent == report.parent:
        return "../" + quote(sources.name) + "/"
    # Do not bake in arbitrary paths, even as a long sequence of ../ steps.
    return None


def payload(rows, cells, proofs, prefix):
    """Intern repeated paths, limits and grants across all declarations."""
    fields = list(next(iter(rows.values())))
    values = {}
    result = []
    evidence = {}
    for index, (name, row) in enumerate(rows.items()):
        result.append([values.setdefault(row[k], len(values)) for k in fields])
        for cell in cells:
            if (name, cell) in proofs:
                evidence.setdefault(index, {})[cell] = proofs[name, cell]
    packed = dict(fields=fields, records=result, strings=list(values), observations=evidence,
                  labels=LABELS, statuses=STATES, prefix=prefix)
    # JSON is embedded as data, not executable JavaScript. Even a malicious
    # declaration or excerpt must be unable to close the script tag.
    return json.dumps(packed, ensure_ascii=False, separators=(",", ":")).replace(
        "<", "\\u003c").replace(">", "\\u003e").replace("&", "\\u0026")


def write_explorer(rows, cells, proofs, mode, out, ledger_path):
    script = Path(__file__).with_name("explorer.html")
    html = script.read_text(encoding="utf-8")
    summary = []
    for cell in cells:
        total = Counter(record[cell] for record in rows.values())
        counts = "".join(f"<td>{total[key]:,}</td>" for key in STATES)
        observed = sum(column == cell for _, column in proofs)
        summary.append(f'<tr><th scope="row">{LABELS[cell]}</th>{counts}<td>{observed:,}</td></tr>')
    html = (html.replace("@@INPUTS@@", escape(mode)).replace("@@ROWS@@", f"{len(rows):,}")
            .replace("@@COUNTS@@", "".join(summary))
            .replace("@@OBSERVED@@", f"{len(proofs):,}")
            .replace("@@DATA@@", payload(rows, cells, proofs, log_prefix(out, ledger_path))))
    (out / "sandbox-explorer.html").write_text(html, encoding="utf-8")
