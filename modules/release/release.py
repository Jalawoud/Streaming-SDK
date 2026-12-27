"""Publish signed core releases from a protected Actions job, or promote existing bytes."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey, Ed25519PublicKey

DAYS = {"canary": 0, "pre-release": 7, "stable": 14}
NAMES = {"canary": "Canary", "pre-release": "Pre-Release", "stable": "Stable"}
DAY = 86400
HISTORY = re.compile(r"snapshot-([1-9][0-9]*)\.json")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def encode(obj):
    return json.dumps(obj, sort_keys=True, separators=(",", ":")).encode()


def sign(key, obj):
    data = encode(obj)
    return dict(manifest=data.decode(), signature=key.sign(data).hex())


def verify(public, envelope):
    data = envelope["manifest"].encode()
    public.verify(bytes.fromhex(envelope["signature"]), data)
    return json.loads(data)


def catalog(pins, channel, snapshot):
    public = Ed25519PublicKey.from_public_bytes(bytes.fromhex(pins["keys"][channel]))
    index = verify(public, json.loads(snapshot))
    require(index["repository"] == pins["repository"] and index["channel"] == channel,
            "wrong repository or channel")
    modules = {}
    for name, item in index["modules"].items():
        meta = verify(public, item)
        require(name == meta["id"] + "--" + meta["target"] and
                re.fullmatch(r"[a-f0-9]{64}", meta["sha256"]), "invalid signed coordinates")
        modules[name] = meta
    return index, modules


def inventory(pins):
    return {entry["id"] + "--" + target: (entry["id"], entry["contract"], target)
            for entry in pins["modules"] for target in entry["targets"]}


def checked(name, data, target):
    require(0 < len(data) <= 128 << 20, "invalid payload size")
    if name == "core.launcher-ui":
        magic = b"qres"
    elif name == "host.ui":
        magic = b"WEB01\n"
    elif name == "host.input":
        require(isinstance(json.loads(data), list) and json.loads(data), "empty keyboard map")
        return
    elif "windows" in target:
        magic = b"MZ"
    elif "apple" in target:
        magic = b"\xcf\xfa\xed\xfe"
    else:
        magic = b"\x7fELF"
    require(data.startswith(magic), f"bad {name} payload for {target}")


def assemble(pins, directory, previous, stamp):
    modules, blobs = {}, {}
    expected = inventory(pins)
    paths = {p.stem: p for p in directory.glob("*.bin")}
    # The Qt resource is portable. Bind the same bytes to each supported ABI.
    if "core.launcher-ui--x86_64-unknown-linux-gnu" in paths:
        for name in expected:
            if name.startswith("core.launcher-ui--"):
                paths[name] = paths["core.launcher-ui--x86_64-unknown-linux-gnu"]
    require(paths.keys() == expected.keys(), f"wrong artifacts {paths.keys() ^ expected.keys()}")
    for name, (module, contract, target) in expected.items():
        path = paths[name]
        require(path.is_file() and not path.is_symlink(), "expected regular artifact")
        data = path.read_bytes()
        checked(module, data, target)
        sha = digest(data)
        blobs[sha] = data
        old = previous.get(name, {})
        # Another component changing must not advance a rolled-back module.
        unchanged = old.get("sha256") == sha and old.get("contract") == contract
        version = old["version"] if unchanged else f"{stamp}.0.0"
        modules[name] = dict(id=module, contract=contract, target=target,
                             version=version, sha256=sha, size=len(data))
    return modules, blobs


def stamp_of(asset):
    return int(datetime.fromisoformat(asset["created_at"].replace("Z", "+00:00")).timestamp())


def eligible(assets, channel, now):
    # Never trust the commit or tag date. Age starts when the signed Canary
    # snapshot was published, after all payloads and the live catalog.
    choices = [(int(m[1]), a) for a in assets.values() if (m := HISTORY.fullmatch(a["name"]))
               and a["state"] == "uploaded" and stamp_of(a) <= now - DAYS[channel] * DAY]
    return max(choices, default=(0, None), key=lambda pair: pair[0])


def gh(*args, data=None):
    return subprocess.run(["gh", *args], input=data, check=True, stdout=subprocess.PIPE).stdout


class GitHub:
    def __init__(self, repo):
        self.repo = repo

    def api(self, path, method="GET", **obj):
        args = ["api", f"repos/{self.repo}/{path}", "-X", method]
        if obj:
            args += ["--input", "-"]
        return json.loads(gh(*args, data=encode(obj) if obj else None) or b"null")

    def pages(self, path):
        result = gh("api", f"repos/{self.repo}/{path}?per_page=100", "--paginate", "--slurp")
        return [entry for page in json.loads(result) for entry in page]

    def read(self, asset):
        require(asset["state"] == "uploaded" and asset["size"] <= 128 << 20, "invalid asset")
        return gh("api", f"repos/{self.repo}/releases/assets/{asset['id']}",
                  "-H", "Accept: application/octet-stream")


class Release:
    def __init__(self, github, channel, releases):
        self.github = github
        self.tag = "modules-" + channel
        self.release = next((r for r in releases if r["tag_name"] == self.tag), None)
        self.assets = {}
        if self.release:
            require(not self.release["draft"] and not self.release.get("immutable"), "unwritable feed")
            self.refresh()

    def refresh(self):
        self.assets = {a["name"]: a for a in self.github.pages(f"releases/{self.release['id']}/assets")}

    def create(self, channel, sha):
        if self.release is None:
            self.release = self.github.api("releases", "POST", tag_name=self.tag,
                target_commitish=sha, name="Core modules · " + NAMES[channel],
                prerelease=channel != "stable", make_latest="false",
                body="Signed core modules. The updater verifies the catalog before use.")

    def upload(self, name, data, replace=False):
        require(re.fullmatch(r"[a-z0-9.-]+", name), "invalid asset name")
        if name in self.assets:
            old = self.assets[name]
            if old.get("digest") == "sha256:" + digest(data):
                return
            if not old.get("digest") and old["state"] == "uploaded" and self.github.read(old) == data:
                return
            require(replace or old["state"] == "starter", "immutable asset conflict")
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / name
            path.write_bytes(data)
            args = ["release", "upload", self.tag, str(path), "-R", self.github.repo]
            if name in self.assets:
                args.append("--clobber")
            gh(*args)
        self.refresh()
        asset = self.assets[name]
        require(asset["state"] == "uploaded" and asset["size"] == len(data), "bad upload size")
        if asset.get("digest"):
            require(asset["digest"] == "sha256:" + digest(data), "bad upload digest")
        else:
            require(self.github.read(asset) == data, "bad upload readback")

    def current(self, pins, channel):
        if "latest.json" not in self.assets:
            return {}, {}
        return catalog(pins, channel, self.github.read(self.assets["latest.json"]))


def publish(github, pins, channel, sha, key, directory, now):
    releases = github.pages("releases")
    canary = Release(github, "canary", releases)
    dest = canary if channel == "canary" else Release(github, channel, releases)
    old, previous = dest.current(pins, channel)
    old_stamp = old.get("stamp", 0)
    if channel == "canary":
        require(github.api("commits/main")["sha"] == sha, "superseded checkout")
        if old.get("source") == sha:
            dest.upload(f"snapshot-{old_stamp}.json", encode(sign(key, old)))
            print("Canary already covers this revision.")
            return
        require(now > old_stamp, "clock moved backwards")
        stamp, source = now, sha
        modules, blobs = assemble(pins, directory, previous, stamp)
    else:
        stamp, candidate = eligible(canary.assets, channel, now)
        if old and stamp <= old_stamp:
            print("No newer eligible Canary snapshot.")
            return
        source, modules, blobs = None, {}, {}
        if candidate:
            index, modules = catalog(pins, "canary", github.read(candidate))
            source = index["source"]
            require(index["stamp"] == stamp and stamp <= now - DAYS[channel] * DAY,
                    "invalid Canary publication date")
            for name, meta in modules.items():
                sha256 = meta["sha256"]
                if sha256 not in blobs:
                    data = github.read(canary.assets[sha256])
                    require(len(data) == meta["size"] and digest(data) == sha256, "Canary digest mismatch")
                    checked(meta["id"], data, meta["target"])
                    blobs[sha256] = data
    require(not source or re.fullmatch("[a-f0-9]{40}", source), "invalid source commit")
    index = dict(repository=github.repo, channel=channel, source=source, stamp=stamp,
                 modules={name: sign(key, meta) for name, meta in modules.items()})
    signed = encode(sign(key, index))
    require(len(signed) <= 256 * 1024, "catalog exceeds SDK limit")
    require(catalog(pins, channel, signed) == (index, modules), "signing key or catalog mismatch")
    dest.create(channel, sha)
    for name, data in blobs.items():
        dest.upload(name, data)
    dest.upload("latest.json", signed, replace=True)
    if channel == "canary":
        dest.upload(f"snapshot-{stamp}.json", signed)
    when = datetime.fromtimestamp(stamp, timezone.utc).strftime("%Y-%m-%d %H:%M UTC") if stamp else ""
    description = (f"Canary build {when} · [{source[:10]}](https://github.com/{github.repo}/commit/{source})"
                   if source else f"Waiting for the first Canary build to reach {DAYS[channel]} days.")
    body = (f"{description}\n\nThis feed contains signed core modules for the built-in updater. "
            "Select the channel in the application. It verifies each payload before use.\n\n"
            + "\n".join(f"- `{name}` · {meta['version']}" for name, meta in sorted(modules.items())))
    github.api(f"releases/{dest.release['id']}", "PATCH", body=body, make_latest="false")
    print(f"Published {channel}: {len(modules)} module targets. {description}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["plan", *DAYS])
    args = parser.parse_args()
    raw = os.environ.pop("MODULE_SIGNING_KEY", "")
    pins = json.loads(Path("updates/channels.json").read_text())
    repo = os.environ["GITHUB_REPOSITORY"]
    sha = os.environ["GITHUB_SHA"]
    require(pins["repository"] == repo and os.environ["GITHUB_REF"] == "refs/heads/main",
            "release repository or branch mismatch")
    github = GitHub(repo)
    if args.action == "plan":
        release = Release(github, "canary", github.pages("releases"))
        index, _ = release.current(pins, "canary")
        build = (index.get("source") != sha or
                 f"snapshot-{index.get('stamp')}.json" not in release.assets)
        with open(os.environ["GITHUB_OUTPUT"], "a") as out:
            print("build=" + str(build).lower(), file=out)
        return
    key = Ed25519PrivateKey.from_private_bytes(bytes.fromhex(raw))
    publish(github, pins, args.action, sha, key, Path("dist"), int(time.time()))


if __name__ == "__main__":
    main()
