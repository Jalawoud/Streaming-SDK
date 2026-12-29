"""Independent owner checks. Only the caller here has access to the source tree."""
import hashlib
import json
from pathlib import Path
import struct
import sys

ABI = Path(__file__).resolve().parents[2]
HOST_METADATA = """
    apollo desktop_clipboard device_output display_engine encode encode_pyrowave
    input input_devices plugins remote_sessions seat_helpers virtual_screen web_console
""".split()
PREFIXES = ("streaming_client_", "streaming_redirection::client::", "streaming_usbip::",
            *(f"streaming_host_{name}::" for name in HOST_METADATA))
NATIVE_HOST = tuple(f"streaming_host_{name}::" for name in """
    desktop_clipboard device_output display_engine encode encode_pyrowave input_devices plugins virtual_screen
""".split())
VECTORS = {"viewer", "keymap", "repository", "native", "transport", "negotiation", "players"}


def require_vectors(table, indices):
    # A deleted vector must not leave a stale positive observation behind.
    methods = set()
    revisions = set()
    for index in indices:
        domain, config, method, request, _ = table[index - 1].split("\t")
        methods.add((domain, method))
        if (domain, method) == ("keymap", "sdl.model"):
            revisions.add(json.loads(request)["sdl"])
        if (domain, method) == ("transport", "video.push") and json.loads(config).get("framing") == 4:
            methods.add((domain, "foundation.push"))
    assert revisions >= {2, 3}
    required = {
        "viewer": """
            actions.valid plugins.canonical plugins.dependencies plugins.inspect plugins.links
            plugins.matches plugins.pin plugins.release_redirect plugins.resolve plugins.status
            plugins.unique plugins.validate timing.contract timing.layout timing.layout.parse timing.snapshot
        """,
        "repository": """
            face.apply manifest.catalog manifest.config manifest.effective manifest.platform
            manifest.preference manifest.relationships manifest.valid_id manifest.validate
            paths.valid_id selection.accept slot.key_claim
        """,
        "keymap": "policy.motors sdl.model sdl.moonlight sdl.moonlight_body",
        "native": """
            add_severity capture_correlate generated interval_error interval_miss loss_fraction
            publish_score remove_severity severity severity_met
        """,
        "transport": """
            controller.attributes controller.binding controller.feedback controller.haptics
            controller.input controller.microphone controller.slot controller.status
            fec.recover fec.repair offer.announce offer.attribute offer.scm offer.select
            foundation.push video.copy video.valid_map
        """,
    }
    missing = {(domain, name) for domain, names in required.items() for name in names.split()} - methods
    assert not missing, missing


def symbols(owner, protocol_values):
    names = set()
    windows = sys.platform == "win32"
    for table in ["public.tsv"] + (["windows.tsv"] if windows else []):
        source = ABI / "parity/constants" / table
        for line in source.read_text(encoding="utf-8").splitlines():
            _, symbol, _, method, _ = line.split("\t")
            if method != "bridge.constants" or not symbol.startswith(PREFIXES):
                continue
            if symbol.startswith("streaming_client_runtime::"):
                continue
            if protocol_values and symbol.startswith(NATIVE_HOST):
                continue
            if windows and symbol in {
                "streaming_host_plugins::observers::MAX_CONFIG",
                "streaming_host_encode_pyrowave::PyroWaveProvider::PREPARE_RTX_HDR",
            }:
                continue
            if symbol == "streaming_host_encode::MODULE" and symbol not in owner:
                # Only Linux builds with FFmpeg expose its update descriptor.
                continue
            assert symbol not in names
            names.add(symbol)
    return names


def constants(sdk, actual, protocol_values):
    with sdk.open("bridge") as bridge:
        owner = json.loads(bridge.call("constants"))
        assert owner["streaming_client_plugins::plugins::local::MAX_IMAGE"] == 3 * 1024 * 1024
        domains = json.loads(bridge.call("domains"))
        keymap = bridge.call("catalog", b"keymap")
        libraries = bridge.call("catalog", b"libraries")
        conversions = {"output", "devices", "display", "codecs"}
        if protocol_values:
            assert conversions.isdisjoint(domains)
        else:
            assert conversions <= set(domains)
            for name in conversions:
                table = ABI / "contracts" / f"{name}.tsv"
                roles = table.parent / "roles" / table.name
                expected = [row for row, role in zip(table.read_bytes().splitlines(keepends=True),
                                                      roles.read_bytes().splitlines(), strict=True)
                            if role == row.split(b"\t", 1)[0] + b"\tshared"]
                assert bridge.call("catalog", name.encode()) == b"".join(expected)
    assert {"players", "repository", "viewer", "transport", "keymap", "native", "libraries"} <= set(domains)
    assert {"hdr", "scheduling", "clipboard", "sound", "client"}.isdisjoint(domains)
    assert {line.split("\t", 1)[0] for line in libraries.decode().splitlines()} == {
        "@open", "apollo.descriptor", "apollo.detect", "apollo.grants", "apollo.is_uuid",
        "apollo.parse_mode", "apollo.rules", "apollo.schema", "apollo.special", "apollo.tile_png",
        "remote.descriptor", "remote.leading_controls", "remote.legacy_session_uuids", "remote.reserved_title"
    }
    assert b"bundled_keys\t" in keymap and b"@share.host_input\t" not in keymap
    if protocol_values:
        assert not any(key.startswith(NATIVE_HOST) for key in owner)
    expected = symbols(owner, protocol_values)
    assert actual.keys() == expected, (actual.keys() - expected, expected - actual.keys())
    assert actual == {name: owner[name] for name in expected}
    assert actual["streaming_client_plugins::plugins::FaceMap::SWAP"] == [1, 0, 3, 2]
    assert actual["streaming_client_sdk::timing_feed::CONTRACT"] == "presentation-timing/1"
    assert actual["streaming_client_plugins::plugins::repository::OFFICIAL"] == "streaming:collection"
    assert actual["streaming_client_input::policy::MODULE"]["contract"] == "client-input-policy/1"
    assert [65, 4, 30] in actual["streaming_host_input::host::KEYS"]
    for value in actual.values():
        if isinstance(value, dict) and "bundled" in value:
            assert set(value) == {"id", "target", "contract", "bundled", "limit"}
            assert all(value.values())


def sample(data):
    root = ABI.parent / "plugins/assets/plugin-collection"
    index = json.loads((root / "index.json").read_bytes())
    entries = {p["id"]: p for p in json.loads(index["catalog"])["plugins"]}
    assert data["empty"] is True
    assert data["filter"] == dict(id="tsuki.shadow-lift", contract="post-process/luma-lut/1")
    digest = entries[data["filter"]["id"]]["sha256"]
    source = (root / "artifacts" / (digest + ".stream")).read_bytes()
    assert hashlib.sha256(source).hexdigest() == digest
    assert bytes(data["eight"]) + struct.pack("<1024H", *data["ten"]) == source.split(b"\n", 3)[3]
    assert data["buttons"] == 0x4001
    assert data["selected"] == dict(filter={"kind": "grayscale"}, active=[], pad=None)
    if sys.platform == "win32":
        assert data["pad"] == dict(id="tsuki.southpaw", contract="controller/face-map/1")
    else:
        assert entries["tsuki.southpaw"]["platforms"] == ["windows"] and data["pad"] is None
    # Independently compute all outputs, including unrelated high and low bits.
    assert data["signed_faces"] == [
        0x8000_0011 | ((mask & 1) << 14) | ((mask & 2) << 11)
        | ((mask & 4) << 13) | ((mask & 8) << 10)
        for mask in range(16)
    ]


def verify(sdk, result, protocol_values):
    table = (ABI / "tests/vectors.tsv").read_text(encoding="utf-8").splitlines()
    indices = [i for i, row in enumerate(table, 1) if row.split("\t", 1)[0] in VECTORS]
    assert result["vectors"] == indices and indices
    require_vectors(table, indices)
    constants(sdk, result["constants"], protocol_values)
    metadata = result["catalog"]
    assert metadata["apollo"] == metadata["remote"]
    assert metadata["apollo"]["id"] == "streaming.client-protocol"
    assert metadata["apollo"]["major"] == 2
    assert {"describe", "event", "menu", "discovery", "artwork"} <= set(metadata["apollo"]["operations"])
    assert metadata["title"] == "Apollo Backwards Compatibility"
    assert metadata["signal"] == "exclusive" and metadata["rate"] == 59940
    assert metadata["access"] == [[index >= bit for bit in range(1, 4)] for index in range(4)]
    assert metadata["leading"] == [1, 2]
    assert metadata["input_bytes"] == (ABI.parent / "modules/host/apollo-compat/assets/input.png").stat().st_size
    for row in table:
        domain, _, method, _, expected = row.split("\t")
        if domain == "libraries" and method in {"apollo.rules", "remote.legacy_session_uuids"}:
            key = "rules" if method == "apollo.rules" else "legacy"
            assert metadata[key] == json.loads(expected)
    sample(result["repository"])
    inputs = result["inputs"]
    assert inputs["keys"] > 90
    assert inputs["host_keys"] == len(result["constants"]["streaming_host_input::host::KEYS"])
    assert inputs["pressed"]["hold"] is True and inputs["released"]["mouse"] is True
    assert bytes(inputs["pcm"]) == struct.pack("<6h", -32768, 32767, 0, -1, 0, 0)
    assert result["messages"][0]["key"] == 21776
    assert result["native"]["pacing"] == 98
    assert [image["id"] for image in result["native"]["views"][2:]] == [19, 21]
    frame = dict(sequence=7, rtp=90000, receive_us=100, reassembled_us=100, source_us=0,
                 capture_host_us=0, processing=0, independent=True, critical=2, offset=0,
                 length=484, packets=[[232, 2], [240, 2], [12, 2]])
    assert result["records"] == [
        dict(start=7, rtp=90000), frame, dict(start=8, rtp=90090),
        dict(frame, sequence=8, rtp=90090, source_us=1000, receive_us=200,
             reassembled_us=1400, packets=[[232, 2], [240, 2], [12, 1]]),
    ]
    signature = hashlib.sha256(json.dumps(result, sort_keys=True).encode()).hexdigest()
    manual = "signed_faces=16 offline_tables=2 "
    return (f"vectors={len(indices)} values={len(result['constants'])} "
            f"keys={inputs['keys']}+{inputs['host_keys']} tables=256+1024 views=4 "
            f"pacing=98 packets=3+2 metadata=13 catalog_rate={metadata['rate']} legacy={len(metadata['legacy'])} "
            f"{manual}receipt_sha256={signature}")


def host_values(sdk, result):
    assert result["pacing"] == dict(overload_samples=4, contention_samples=5, recovery_samples=6,
                                    overload_floor=.8, contention_floor=.93, recovery_multiplier=1.015)
    with sdk.open("reporting", {}) as endpoint:
        assert result["reasons"] == json.loads(endpoint.call("reason.all"))
    registry = {row["reason"]: row for row in result["reasons"]}
    assert len(registry) == len(result["reasons"])
    assert {item["classification"] for item in registry.values()} == {
        "critical", "warning", "security_policy", "informational"
    }
    assert registry["HDR_UNAVAILABLE"]["summary"] == "HDR is unavailable"
    assert registry["SESSION_ENDED_NORMALLY"]["classification"] == "informational"
    admission = result["admission"]
    assert admission["policy"] == 7 and admission["driver"] == "Vibeshine VKMS"
    request, session = admission["targets"]
    assert (request["kind"], session["kind"]) == ("request", "session")
    assert 0 < request["serial"] < session["serial"]
    assert result["available"] == dict(user=["ordinary", "user_only"], admin=["admin", "ordinary"],
                                       root=["admin", "ordinary", "root_only"])
    signature = hashlib.sha256(json.dumps(result, sort_keys=True).encode()).hexdigest()
    return (f"reasons={len(registry)} policy=7 targets=2 package_formats=2 "
            f"levels=3 activations=0 receipt_sha256={signature}")


def protocol(result):
    assert result["public"] == [1, 1, 3, 2, 5, 4, 0]
    assert result["discovery"] == dict(
        alias="input", uuid="input", launchers=[["input_enabled", 17]],
        states=[[0, "STREAMING_SERVER_FREE"], [17, "STREAMING_SERVER_BUSY"]])
    stages = [[f"client.{point}_{operation}.v1", point == "before" or operation == "auth"]
              for operation in ("auth", "dispatch", "discovery", "catalog", "cancel", "pair", "launch", "action")
              for point in ("before", "after")]
    assert result["policy"] == dict(allowed=[True, True, False, False, False, False], hooks=stages)
    assert result["route"] == dict(
        captures={"id": "17", "shape": "tile"},
        ranges=[dict(start=20, end=26), dict(start=92, end=100), dict(start=96, end=100), None, None],
        replies=[["binary", [0, 255]], ["text", list(b"ready")], ["json", list(b'{"selection":17}')]])
    assert result["launch"] == dict(
        fps=60, scaled=dict(width=1440, height=810, refresh_millihz=59940),
        agreements=[[k, True, False] for k in ("version", "percent", "features", "video")],
        lanes=[0, 5, 9], adjustments=["bitrate", "fec"])
    packets = struct.pack("<QIHBQIHB", 9000, 112, 1200, 2, 9120, 1, 680, 3)
    assert bytes(result["packets"]) == packets
    signature = hashlib.sha256(json.dumps(result, sort_keys=True).encode()).hexdigest()
    return (f"abi=1 statuses=6 hooks={len(stages)} allowed=2/6 replies=3 agreements=4 "
            f"datagram_bytes={len(packets)} receipt_sha256={signature}")
