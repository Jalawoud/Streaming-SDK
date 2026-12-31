"""Offline command and permission controls for the real desktop companion.

Supply the build of plugins/companion to test. A disposable identity, application
profile, bundled directory and the SDK's signed sample collection are the only
inputs. No configured plugin, external repository, network or UI is required.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import zipfile

OFFICIAL = "streaming:collection"
FILTER = "tsuki.shadow-lift"
INVALID_PIN = "0" * 64


def exercise(companion, collection, work):
    profile, bundled = work / "profile", work / "bundle"
    profile.mkdir()
    bundled.mkdir()

    def call(*command, code="ok", identity="example.test.manager"):
        result = subprocess.run([
            str(companion), "--private-data", str(profile),
            "--bundled-plugins", str(bundled), "--app-id", identity,
            "--app-version", "1.0.0", "plugins", "manage", *command
        ], cwd=work, capture_output=True, timeout=20, check=True, encoding="utf-8")
        lines = [json.loads(line) for line in result.stdout.splitlines()]
        reply = lines.pop()
        assert all("ok" not in row and isinstance(row["phase"], str) for row in lines), lines
        assert reply["code"] == code and reply["ok"] == (code == "ok"), (command[0], reply.get("code"), code)
        return reply

    def snapshot(**kwargs):
        return call("state", **kwargs)["state"]

    before = snapshot()
    row = next(row for row in before["available"] if row["id"] == FILTER)
    pin = row["review"]["pin"]
    assert not before["installed"] and len(pin) == 64
    preview = call("preview", OFFICIAL)["preview"]
    assert preview["official"] and preview["address"] == OFFICIAL
    assert preview["fingerprint"] == before["repositories"][0]["fingerprint"]
    call("trust", OFFICIAL, preview["fingerprint"], code="built_in")
    call("remove-repo", OFFICIAL, code="built_in")
    assert call("refresh", OFFICIAL)["state"]["repositories"] == before["repositories"]
    print("PASS preview(2), refresh(2), trust(3) and remove-repo(2) protected collection")
    call("install", OFFICIAL, FILTER, INVALID_PIN, code="review_required")
    assert not snapshot()["installed"]
    for tail in ((pin,), ()):
        installed = call("install", OFFICIAL, FILTER, *tail)["state"]["installed"]
        assert len(installed) == 1 and installed[0]["id"] == FILTER and not installed[0]["enabled"]
        call("install", OFFICIAL, FILTER, code="already_installed")
        call("update", FILTER, code="no_update")
        call("update", FILTER, INVALID_PIN, code="review_required")
        assert snapshot()["installed"] == installed
        for channel in ("pre-release", "stable"):
            call("channel", FILTER, OFFICIAL, channel)
            rows = snapshot()["installed"]
            assert next(r["channel"] for r in rows if r["id"] == FILTER) == channel
        call("uninstall", FILTER)
    print("PASS install(3/4) disabled, duplicate and wrong pin denied, channel(4) round-trip")
    print("PASS update(2/3) no newer release and wrong review pin left state intact")

    package = work / "signed collection.zip"
    with zipfile.ZipFile(package, "w", zipfile.ZIP_DEFLATED) as archive:
        for file in [collection / "index.json", *sorted((collection / "artifacts").iterdir())]:
            archive.write(file, file.relative_to(collection).as_posix())
    review = call("preview", str(package), "zip")["preview"]
    address, pin = review["address"], review["pin"]
    assert len(pin) == 64 and address != OFFICIAL
    call("install-release", str(package), "zip", INVALID_PIN, FILTER, code="release_changed")
    assert not snapshot()["installed"]
    call("install-release", str(package), "zip", pin, FILTER)
    package.unlink()
    assert not snapshot(identity="example.test.other")["installed"]
    assert snapshot()["installed"][0]["id"] == FILTER
    call("refresh", address, code="reimport")
    call("remove-repo", address, code="repo_in_use")
    call("uninstall", FILTER)
    call("remove-repo", address)
    assert snapshot()["repositories"] == before["repositories"]
    print("PASS preview(3), install-release(5), refresh and remove-repo(2) with a signed local ZIP")

    # Discovery and settings metadata must not execute either empty library.
    for suffix in ("first", "second"):
        owner = "core.video-filter." + suffix
        binding = {
            "id": owner, "name": suffix, "contract": "video-filter/1",
            "claims": {"video-filter": "exclusive"},
            "settings": [{"key": "amount", "label": "Amount", "kind": "integer",
                          "min": 0, "max": 100, "default": 5}],
        }
        (bundled / ("video-filter." + suffix + ".json")).write_text(json.dumps(binding), encoding="utf-8")
        extension = ".dll" if os.name == "nt" else ".dylib" if sys.platform == "darwin" else ".so"
        (bundled / (owner + extension)).touch()
    original = snapshot()
    owner = "core.video-filter.first"
    assert original["choices"][0]["needed"]
    page = next(r for r in original["settings"]["pages"] if r["id"] == owner)
    save = ("save-settings", owner, page["revision"], '{"amount":25}')
    call(*save)
    call(*save, code="stale_settings")
    call("choose", "video-filter", owner)
    changed = snapshot()
    assert changed["choices"][0]["active"] == [owner]
    assert next(r for r in changed["settings"]["pages"] if r["id"] == owner)["config"]["amount"] == 25
    other = snapshot(identity="example.test.other")
    assert other["choices"] == original["choices"] and other["settings"] == original["settings"]
    print("PASS save-settings(4) stale revision denied and choose(3) only after explicit exclusive claims")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("companion", type=Path)
    parser.add_argument("--collection", type=Path,
                        default=Path(__file__).resolve().parents[2] / "plugins/assets/plugin-collection")
    args = parser.parse_args()
    binary = args.companion.resolve(strict=True)
    print("companion SHA256", hashlib.sha256(binary.read_bytes()).hexdigest())
    with tempfile.TemporaryDirectory(prefix="scoped-manager-") as directory:
        exercise(binary, args.collection.resolve(strict=True), Path(directory).resolve())
