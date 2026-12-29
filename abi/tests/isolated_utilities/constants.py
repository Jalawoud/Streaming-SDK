"""Check every public value compiled into the embedded host-api build."""
import hashlib
import json
from pathlib import Path
import sys

PUBLIC = Path(__file__).resolve().parents[2] / "parity" / "constants"
EMBEDDED = {
    "streaming_compat", "streaming_host_layers", "streaming_host_network_reporting",
    "streaming_host_sdk", "streaming_host_services", "streaming_portable",
    "streaming_security", "streaming_updates",
}


def symbols():
    names = set()
    for table in ["public.tsv"] + (["windows.tsv"] if sys.platform == "win32" else []):
        for line in (PUBLIC / table).read_text(encoding="utf-8").splitlines():
            _, symbol, _, method, _ = line.split("\t")
            if method != "bridge.constants":
                continue
            if symbol.split("::", 1)[0] not in EMBEDDED:
                continue
            if sys.platform == "win32" and symbol.startswith((
                "streaming_host_sdk::stream::dmabuf::", "streaming_host_sdk::frame_processor::",
            )):
                continue
            assert symbol not in names
            names.add(symbol)
    return names


# These cases use a fresh local endpoint for each fixed vector. No live
# authority, filesystem configuration, broker, callback or application service
# is supplied. A successful vector covers just its asserted byte result.
DOMAINS = set("""
    bridge application capture diagnostics encoder interfaces network portable
    protocol reporting session state transport
""".split())


def vector_indices():
    table = Path(__file__).resolve().parents[1] / "vectors.tsv"
    selected = []
    for n, line in enumerate(table.read_text(encoding="ascii").splitlines(), 1):
        domain, _, method, _, _ = line.split("\t")
        if domain not in DOMAINS:
            continue
        if sys.platform == "win32" and (domain, method) == ("encoder", "drm_pq"):
            continue
        if sys.platform == "win32" and domain == "capture" and (
            method.startswith("gamma.") or method == "processor.validate"
        ):
            continue
        selected.append(n)
    return selected


def constants(sdk, spawn):
    with spawn("C") as pipe:
        pipe.send({"check": "constants"})
        response = pipe.frame()
    rows = vector_indices()
    assert rows and response["vectors"] == rows
    assert response["private_store"]
    checks = response["local"]
    peak = 860 if sys.platform.startswith("linux") else None
    assert checks["validation"] == [[True, False], peak, {"level": 3}, [[7, 90000], 1, 3]]
    assert checks["interfaces"] == [42, "No provider is registered for this interface"]
    assert checks["diagnostics"] == [91, 3, 1]
    assert checks["media"] == [1000, 250, 88, [[2, 2], 73, 551]]
    gamma = [32768, 65535, 65535] if sys.platform.startswith("linux") else None
    assert checks["stream"] == [[32, 3, 0, 32767, 150, 25], [1, 16384], gamma]
    assert checks["state"] == [
        {"active": False, "gain": 48}, "fixture.volume", 2, "streaming.settings.set.gain",
    ]
    assert checks["session"] == [
        [42, 33, 5, 311, 61, 47, [70, 81], 155], [128, 64, 16],
        dict(selected=4, lifecycle="ready", starting=1, stopping=1, retained=1, streaming=1), 9,
    ]
    assert checks["transforms"] == {
        "axes": [50, 125], "haptic_frames": 240, "motors": [1000, 500],
        "pcm": [[6000, -6000], [-2000, 3000]], "sticks": [301, 0, 0, -17001],
    }
    values = response["constants"]
    expected = symbols()
    assert values.keys() == expected, sorted(values.keys() ^ expected)
    with sdk.open("bridge") as bridge:
        owner = json.loads(bridge.call("constants"))
    assert values == {key: owner[key] for key in expected}
    payload = json.dumps(values, sort_keys=True, separators=(",", ":")).encode()
    domains = response["domains"]
    assert len(domains) == len(set(domains)) and {"session", "bridge", "protocol"} <= set(domains)
    return dict(symbols=len(expected), sha256=hashlib.sha256(payload).hexdigest(),
                domains=sorted(domains), byte_vectors=len(rows), prefix=True, invalid_rejected=True,
                binary_echo=True, store=True, local=checks)
