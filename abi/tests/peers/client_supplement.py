"""Client-only call assertions for private hardware-independent test profiles."""
import json
import os
from pathlib import Path
from unittest.mock import patch
import zipfile

from linux_client import TESTS, gamestream, packaged
from scenarios import Scenario


def pairing(root):
    for label, recover_host in [("pair", False), ("pair_host", True)]:
        subdir = root / label
        subdir.mkdir(mode=0o700)
        gamestream(Scenario, subdir, recover_host=recover_host)


def session(root):
    # These are the SDK's private test DLLs built with stream_provider.c.
    # They speak only to the disposable server on 127.0.0.1 in packaged().
    config = root / "config"
    config.mkdir(mode=0o700)
    with patch.dict(os.environ, HOME=str(root), XDG_CONFIG_HOME=str(config),
                    XDG_DATA_HOME=str(root / "data"), SDL_VIDEODRIVER="unavailable"):
        packaged(Scenario, root)


def renderer(root):
    from portable_playback_cases import callbacks
    sample = (TESTS.parent / "assets/sweep-720p.h264au").read_bytes()
    end = 0
    for _ in range(3):
        end += 4 + int.from_bytes(sample[end:end + 4], "big")
        assert end <= len(sample)
    clip = root / "short.h264au"
    clip.write_bytes(sample[:end])
    private, bundled = root / "profile", root / "empty"
    private.mkdir(mode=0o700)
    bundled.mkdir(mode=0o700)
    config = dict(name="Renderer fixture", id="org.example.playback", private_data=str(private),
                  bundled_plugins=str(bundled))
    with patch.dict(os.environ, SDL_RENDER_DRIVER="software"):
        callbacks(Scenario, config, sample[:end])
        callbacks(Scenario, config, sample[:end], clip=clip)


def catalog(root):
    from plugin_repository_cases import PICK, selected
    private, bundled = root / "profile", root / "bundle"
    private.mkdir(mode=0o700)
    bundled.mkdir(mode=0o700)
    config = dict(name="Preview", id="org.example.catalog", version="1.0.0",
                  private_data=str(private), bundled_plugins=str(bundled))
    for suffix in ("first", "second"):
        plugin = "core.video-filter." + suffix
        manifest = dict(id=plugin, name=suffix, contract="video-filter/1")
        (bundled / (plugin + (".dll" if os.name == "nt" else ".so"))).touch()
        (bundled / f"video-filter.{suffix}.json").write_text(json.dumps(manifest))
    s = Scenario("client", config)
    s.call("plugins.state", result=lambda raw: not any(
        row["claim"] == "video-filter" for row in json.loads(raw)["choices"]))
    s.error("plugins.choose", ["video-filter", PICK], 2, lambda raw: b"settings changed" in raw)
    s.run(subset=True)
    for path in bundled.glob("video-filter.*.json"):
        manifest = json.loads(path.read_text())
        manifest["claims"] = {"video-filter": "exclusive"}
        path.write_text(json.dumps(manifest))
    collection = TESTS.parents[1] / "plugins/assets/plugin-collection"
    archive = root / "signed.zip"
    with zipfile.ZipFile(archive, "w") as bundle:
        for path in [collection / "index.json", *sorted((collection / "artifacts").iterdir())]:
            bundle.write(path, path.relative_to(collection).as_posix())
    preview = {}

    def reviewed(raw):
        result = json.loads(raw)
        preview.update(result["preview"])
        return (result["ok"] and len(preview["pin"]) == 64
                and preview["address"] != "streaming:collection")

    s = Scenario("client", config)
    s.call("plugins.state", result=lambda raw: any(
        row["claim"] == "video-filter" and row["needed"] for row in json.loads(raw)["choices"]))
    s.call("plugins.choose", ["video-filter", PICK], selected)
    s.call("plugins.request", ["preview", str(archive), "zip"], reviewed)
    s.run(subset=True)

    plugin = "tsuki.shadow-lift"
    address = preview["address"]
    install = ["install-release", str(archive), "zip"]
    s = Scenario("client", config)
    s.error("plugins.request", install + ["0" * 64, plugin], 2)
    s.call("plugins.state", result=lambda raw: json.loads(raw)["installed"] == [])
    s.call("plugins.request", install + [preview["pin"], plugin],
           lambda raw: json.loads(raw)["state"]["installed"][0]["id"] == plugin)
    s.error("plugins.remove_repository", address, 2)
    s.call("plugins.uninstall", plugin, lambda raw: json.loads(raw)["installed"] == [])
    s.call("plugins.remove_repository", address, lambda raw: all(
        row["official"] for row in json.loads(raw)["repositories"]))
    s.run(subset=True)


def upgrade(root):
    """Cache two signed data-only releases, then update offline after channel approval."""
    from tempfile import TemporaryDirectory
    from plugin_repository_cases import PLUGIN, openssl, release
    private, bundled = root / "profile", root / "bundle"
    private.mkdir(mode=0o700)
    bundled.mkdir(mode=0o700)
    config = dict(id="org.example.upgrade", version="1.0.0", private_data=str(private),
                  bundled_plugins=str(bundled))
    archive = root / "local.zip"
    with TemporaryDirectory(dir=root) as work:
        keys = Path(work)
        openssl(keys, "genpkey", "-algorithm", "Ed25519", "-out", "publisher")
        public = openssl(keys, "pkey", "-in", "publisher", "-pubout", "-outform", "der")[-32:]
        first = release(keys, public, 1, [1, 0, 3, 2])
        second = release(keys, public, 2, [2, 3, 0, 1])
        stable, candidate = (json.loads(json.loads(x.pop("/index.json"))["catalog"])
                             for x in (first, second))
        candidate["plugins"][0]["version"] = "2.0.0-rc.1"
        candidate["plugins"].extend(stable["plugins"])
        catalog = json.dumps(candidate)
        (keys / "message").write_bytes(catalog.encode())
        signature = openssl(keys, "pkeyutl", "-sign", "-rawin", "-inkey", "publisher",
                            "-in", "message")
        index = dict(key=public.hex(), catalog=catalog, signature=signature.hex())
        with zipfile.ZipFile(archive, "w") as bundle:
            bundle.writestr("index.json", json.dumps(index))
            for path, data in {**first, **second}.items():
                bundle.writestr(path.removeprefix("/"), data)

    preview = {}

    def reviewed(raw):
        preview.update(json.loads(raw)["preview"])
        return preview["items"][0]["version"] == "1.0.0"

    s = Scenario("client", dict(config, name="Update test"))
    s.call("plugins.request", ["preview", str(archive), "zip"], reviewed)
    s.run(subset=True)
    s = Scenario("client", dict(config, name="Update test"))
    s.call("plugins.request", ["install-release", str(archive), "zip", preview["pin"], PLUGIN],
           lambda raw: json.loads(raw)["state"]["installed"][0]["version"] == "1.0.0")
    s.error("plugins.update", PLUGIN, 2, lambda msg: b"no newer version" in msg)
    s.run(subset=True)
    archive.unlink()
    s = Scenario("client", dict(config, name="Update test"))
    s.call("plugins.request", ["channel", PLUGIN, preview["address"], "pre-release"],
           lambda raw: json.loads(raw)["state"]["installed"][0]["updateAvailable"] is True)
    s.call("plugins.update", PLUGIN, lambda raw: all(
        json.loads(raw)["installed"][0][key] == value for key, value in
        [("version", "2.0.0-rc.1"), ("packageStatus", "verified"), ("updateAvailable", False)]))
    s.run(subset=True)
    installed = {}

    def receipt(raw):
        installed.update(json.loads(raw)["installed"][PLUGIN])
        return (installed["key"] == public.hex() and installed["repo"] == preview["address"]
                and installed["manifest"]["sha256"] == candidate["plugins"][0]["sha256"])

    s = Scenario("repository", config)
    s.call("store.verify", PLUGIN, None)
    s.call("store.read", result=receipt)
    s.error("artifact", [preview["address"], PLUGIN, None], 2,
            lambda msg: msg.startswith(b"reimport: "))
    s.error("map", 0x1000, 1, b"no matching verified operation")
    s.run(subset=True)
    pinned = dict(id=PLUGIN, contract="controller/face-map/1", publisher_key=list(public),
                  sha256=list(bytes.fromhex(installed["manifest"]["sha256"])))
    data = {key: list(bytes.fromhex(installed[key])) for key in ("bytes", "signature")}
    s = Scenario("repository", dict(offline=pinned, artifact=data), peer=False)
    s.call("map", 0x1000, 0x4000)
    s.call("release", result=None)
    s.error("map", 0x1000, 1, b"no matching verified operation")
    s.run(subset=True)
    s = Scenario("client", dict(config, name="Update test"))
    s.call("plugins.uninstall", PLUGIN, lambda raw: json.loads(raw)["installed"] == [])
    s.call("plugins.remove_repository", preview["address"],
           lambda raw: all(row["official"] for row in json.loads(raw)["repositories"]))
    s.run(subset=True)


CASES = {"upgrade": upgrade, "pairing": pairing, "session": session,
         "renderer": renderer, "catalog": catalog}
