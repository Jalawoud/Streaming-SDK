"""Stage the library_view or stream_limits example for review in a new local directory.

Nothing is approved or executed. Use the matching target build and review
both the installed artifact digests and the proposed operation. Approve the
selected titles or exact stream constraints separately.
"""
import argparse
import hashlib
import json
from pathlib import Path
import shutil


def artifact(path):
    return {"path": str(path), "sha256": hashlib.sha256(path.read_bytes()).hexdigest()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("worker", type=Path)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--limits", action="store_true", help="stage the stream_limits worker")
    args = parser.parse_args()
    name, interface, method, group = (
        ("stream-limits", "streaming.limits", "propose", "limits") if args.limits else
        ("library-view", "streaming.library", "project", "display")
    )
    if not args.worker.is_file() or not 0 < args.worker.stat().st_size <= 64 << 20:
        parser.error("use a regular worker executable up to 64 MiB")
    args.directory.mkdir(mode=0o700)
    root = args.directory.resolve()
    image = root / f"{name}.worker"
    shutil.copy2(args.worker, image)
    manifest = root / f"{name}.json"
    manifest.write_text(json.dumps({
        "plugin": {"source": f"https://github.com/example/{name}", "version": "1.0.0",
                   "provides": {interface: "1.0.0"}},
        "kind": "worker",
        "descriptor": {"id": interface, "major": 1, "minor": 0, "operations": [method]},
    }, indent=2), encoding="utf-8")
    review = root / "review.json"
    review.write_text(json.dumps({
        "name": group, "version": 1,
        "installations": [{"id": name, "revision": 1, "entries": [method],
                           "image": artifact(image), "manifest": artifact(manifest)}],
    }, indent=2), encoding="utf-8")
    print(review)


if __name__ == "__main__":
    main()
