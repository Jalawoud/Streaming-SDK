"""Check a separate trusted full player build, without opening input or display devices."""
import argparse
from base64 import b64encode
from contextlib import ExitStack, chdir
from hashlib import sha256
from http.server import HTTPServer
import json
import os
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import tomllib

ABI = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ABI / "bindings/python"), str(ABI / "tests/peers")]
from linux_client import Advertisement, LOCAL, serving
from repository_cases import COLLECTION, PAD, artifacts
from streaming_sdk import SDK, SDKError


def refused(function, *args):
    try:
        function(*args)
    except SDKError:
        return
    raise AssertionError("expected refusal")


def catalog(sdk):
    # Direct ABI control for a full host-modules build. No provider dispatch,
    # operator configuration, Steam roots or protocol caller is supplied.
    with sdk.open("libraries", {}) as api:
        schema = json.loads(api.call("apollo.schema"))
        fields = {field["key"]: field for field in schema["fields"]}
        assert len(fields) == len(schema["fields"])
        assert schema["title"] == "Apollo Backwards Compatibility"
        assert fields["mode"]["kind"] == "choice" and fields["mode"]["default"] == "auto"
        assert [item["value"] for item in fields["mode"]["options"]] == ["auto", "enabled", "disabled"]
        assert fields["enable_pairing"]["default"] is True
        assert fields["pairing_permissions"]["default"] is False
        assert fields["fallback_mode"]["default"] == "1920x1080x60"
        assert api.call_json("apollo.is_uuid", "8CB5C136-DA67-4F99-B4A1-F9CD35005CF4") is True
        assert api.call_json("apollo.is_uuid", "8CB5C136-DA67-4F99-B4A1-F9CD35005CFZ") is False
        assert api.call_json("apollo.special", 0x7FFFFFFB) is True
        assert api.call_json("apollo.special", 42) is False
        assert api.call_json("remote.reserved_title", "  REMOTE Monitor") is True
        assert api.call_json("remote.reserved_title", "Remote Monitoring") is False
    return len(fields)


def offline_map(sdk, root, config):
    # This is explicit trusted file verification. The signed managed package's
    # Windows platform filter is tested separately in the no-file worker.
    index = json.loads((COLLECTION / "index.json").read_bytes())
    items = json.loads(index["catalog"])["plugins"]
    entry, = [item for item in items if item["id"] == PAD]
    raw, signature = artifacts(entry)
    assert raw.split(b"\n", 3)[3] == bytes([0, 2, 1, 3])
    key = root / "publisher.pem"
    der = bytes.fromhex("302a300506032b6570032100" + index["key"])
    key.write_bytes(b"-----BEGIN PUBLIC KEY-----\n" + b64encode(der) + b"\n-----END PUBLIC KEY-----\n")
    package = root / "manual"
    package.mkdir()
    (package / "module.stream").write_bytes(raw)
    (package / "module.sig").write_bytes(signature)
    with sdk.open("repository", config) as api:
        info = api.call_json("verify", [str(package), str(key), None])
        assert info == dict(id=PAD, contract="controller/face-map/1")
        for nibble in range(16):
            buttons = (nibble << 12) | 0x11
            mapped = (buttons & ~0x6000) | ((buttons & 0x2000) << 1) | ((buttons & 0x4000) >> 1)
            assert api.call_json("map", buttons) == mapped
        api.call("release")
        refused(api.call_json, "map", 0x2001)


def action(client):
    # Synthetic idle advertisement, exactly one cleartext loopback probe.
    # The returned Launch value is a proposal. No session is started.
    refused(client.call_json, "session_action", [42, False])
    refused(client.call, "require_idle")
    with HTTPServer(LOCAL, Advertisement) as ad, serving(ad):
        ad.identity = "a345c0c5-f9f2-4794-b5f2-16bfeaf80822"
        ad.port = ad.server_port
        ad.requests = []
        info = client.call_json("probe", f"127.0.0.1:{ad.server_port}")["server"]
        assert info["activity"] == "Idle" and info["id"] == ad.identity
        assert json.loads(client.call("require_idle")) is None
        assert client.call_json("session_action", [42, False]) == dict(action="Launch", resume=False)
        refused(client.call_json, "session_action", [42, True])
        assert ad.requests == ["/serverinfo"]


def check(sdk, root):
    store = root / "profile"
    modules = root / "modules"
    store.mkdir(mode=0o700)
    modules.mkdir(mode=0o700)
    config = dict(id="org.example.clocktest", version="2.3.4",
                  private_data=str(store), bundled_plugins=str(modules))
    offline_map(sdk, root, config)
    runtime = tomllib.loads((ABI.parent / "runtime/Cargo.toml").read_text(encoding="utf-8"))
    expected = runtime["package"]["version"]
    with sdk.open("bridge") as bridge, sdk.open("viewer", {}) as viewer:
        values = json.loads(bridge.call("constants", b"streaming_client_runtime::RUNTIME_VERSION"))
        assert values == {"streaming_client_runtime::RUNTIME_VERSION": expected}
        assert json.loads(viewer.call("runtime.version")) == expected
    with sdk.open("client", dict(config, name="Private SDK utility")) as client:
        assert json.loads(client.call("version")) == expected
        assert client.call_json("mode", "1280x720x60") == dict(width=1280, height=720, fps=60, pixels=921600)
        refused(client.call_json, "mode", "8192x8192x60")
        plan = dict(presentation="windowed,1,1", vrr=True)
        refused(client.call_json, "presentation", dict(plan, latency="--fixed-composition-control"))
        assert client.call_json("presentation", dict(plan, latency="--ultra-low-latency")) == dict(
            window="windowed", effective_window="borderless", vsync=True, pacing=True, latency=1)
        action(client)
    return expected


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("qualification requires Python assertions")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--owner", required=True, type=Path)
    parser.add_argument("--dll-dir", type=Path, action="append", default=[],
                        help="Windows owner DLL directory, repeat as needed")
    parser.add_argument("--catalog-only", action="store_true",
                        help="Use only the trusted host-modules metadata controls")
    args = parser.parse_args()
    if args.dll_dir and os.name != "nt":
        parser.error("--dll-dir is Windows only")
    library = args.owner.resolve(strict=True)
    directories = [p.resolve(strict=True) for p in args.dll_dir]
    digest = sha256(library.read_bytes()).hexdigest()
    with TemporaryDirectory() as temp, chdir(temp), ExitStack() as handles:
        root = Path.cwd()
        for name in list(os.environ):
            if name.startswith("STREAMING_") or name in ("DISPLAY", "WAYLAND_DISPLAY"):
                del os.environ[name]
        for name in ("HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "PROGRAMDATA", "TEMP",
                     "TMP", "TMPDIR", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME"):
            os.environ[name] = str(root)
        os.environ.update(SDL_VIDEODRIVER="dummy", SDL_AUDIODRIVER="dummy")
        if os.name == "nt":
            for directory in dict.fromkeys([library.parent, *directories]):
                handles.enter_context(os.add_dll_directory(str(directory)))
        if args.catalog_only:
            count = catalog(SDK(library))
        else:
            version = check(SDK(library), root)
    assert sha256(library.read_bytes()).hexdigest() == digest
    if args.catalog_only:
        print("trusted catalog ok", "owner_sha256=" + digest, "fields=" + str(count),
              "uuid=true+false special=true+false reserved=true+false")
    else:
        print("trusted full client ok", "owner_sha256=" + digest, "runtime=" + version,
              "mode=1280x720x60 effective=borderless idle=Launch manual_masks=16 released=true",
              "loopback_probes=1 launch_requests=0")
