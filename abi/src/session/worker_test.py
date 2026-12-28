"""Drive the SDK worker stdio contract in separate Python processes."""

import io
import json
import os
from pathlib import Path
import struct
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "bindings/python"))
from streaming_sdk import SDK, SDKError

INFO = {
    "session_id": 1, "generation": 4, "resuming": False, "app_id": 3,
    "width": 640, "height": 480, "fps": 60, "bitrate_bps": 1000000,
    "codec": "H264", "bit_depth": "Eight", "chroma": "Yuv420",
    "hdr_requested": False, "audio": True, "audio_duration_ms": 5,
    "controller": True, "haptics_pcm": False,
}


def worker(method, data):
    assert json.loads(data) == INFO
    value = {
        "session.prepare": {"invert_left_y": True},
        "session.frame_plan": [[1000, 0, 0, 0], [0, 1000, 0, 0], [0, 0, 1000, 0]],
        "session.input_plan": {"pointer_percent": 66},
    }[method]
    return json.dumps({
        "result": {"Ok": value}, "decision": {"disposition": "Fulfilled"}
    }).encode()


def frame(operation, caller, scoped):
    request = {"caller": caller, "operation": operation, "payload": json.dumps(INFO)}
    if scoped:
        request = {"id": list(os.urandom(16)), "request": request}
    encoded = json.dumps(request).encode()
    return struct.pack(">I", len(encoded)) + encoded


def read(stream):
    size, = struct.unpack(">I", stream.read(4))
    return json.loads(stream.read(size))


def check(scoped, mode, operation):
    config = {"interface": "sample.session", "mode": mode}
    if mode == "processing":
        config["operations"] = [operation]
    requests = b"".join(
        frame(operation, caller, scoped) for caller in ["other", "builtin:moonlight"]
    )
    proc = subprocess.run(
        [sys.executable, "-B", __file__, json.dumps(config)],
        input=requests, capture_output=True, timeout=10,
        env=dict(os.environ, STREAMING_SCOPED_CALLS=str(int(scoped))),
    )
    assert proc.returncode == 0, proc.stderr
    out = io.BytesIO(proc.stdout)
    hello, denied, success = read(out), read(out), read(out)
    assert hello["protocol"] == "streaming.interfaces.v" + ("4" if scoped else "3")
    assert hello["descriptor"]["id"] == config["interface"]
    assert operation in hello["descriptor"]["operations"]
    assert denied["result"] == {"Err": "ProviderFailed"}, denied
    assert denied["decision"]["explanation"]["operation"] == "session.caller"
    assert success["decision"]["disposition"] == "Fulfilled"
    result = json.loads(success["result"]["Ok"])
    if mode == "listener":
        assert result["invert_left_y"] is True
    elif mode == "frame":
        assert result[0] == [1000, 0, 0, 0]
    else:
        assert result == {"pointer_percent": 66}
    assert out.read() == b""
    print(hello["protocol"], mode, "denial, recovery and shutdown passed")


def check_host_callbacks(sdk):
    """Exercise callback leases through the C API and Python adapter."""
    calls = []

    def denied(action):
        try:
            action()
        except SDKError:
            return
        raise AssertionError("callback grant escaped its authorizing scope")

    def peer(method, data):
        calls.append(method)
        if method in ("session.application", "session.stream.install"):
            assert json.loads(data) == INFO
            assert sdk.service("worker.cancelled") == b"false"
            denied(lambda: sdk.service("settings/1/get"))
            claim = json.dumps({"after_release": method}).encode()
            assert sdk.service("worker.reserve", claim) == b"null"
            assert sdk.service("worker.defer_cleanup", json.dumps(method).encode()) == b"null"
            return b""
        if method == "worker.cleanup":
            denied(lambda: sdk.service("worker.cancelled"))
            calls.append(json.loads(data))
            return b"null"
        if method == "session.application.cleanup":
            return b""
        if method == "session.prepare":
            denied(lambda: sdk.service("worker.cancelled"))
            denied(lambda: sdk.service("settings/2/get"))
            assert sdk.service("settings/1/get", b"\xff\x00") == b"\x00\xff"
            return worker(method, data)
        if method == "session.service/settings/1/get":
            denied(lambda: sdk.service("settings/1/get"))
            return data[::-1]
        if method == "session.encoder.input":
            denied(lambda: sdk.service("worker.cancelled"))
            assert sdk.view_bytes("pixels") == b"rgba"
            return data[:-4] + b"RGBA"
        if method == "session.encoder.submit":
            assert sdk.view_bytes("pixels") == b"RGBA"
            output = {"sequence": 2, "timestamp_ns": 123, "keyframe": True,
                      "after_reference_invalidation": False, "pyrowave": None}
            return json.dumps({"Output": output}).encode() + b"\nabc"
        if method == "session.encoder.output":
            return data[:-3] + b"xyz"
        raise AssertionError(method)

    cfg = {"services": [{"interface": "settings", "major": 1, "operation": "get"}],
           "application": True, "stream_context": True, "pipeline": {"encoder": True}}
    with sdk.open("session", cfg, peer) as endpoint:
        assert endpoint.call("application", json.dumps(INFO).encode()) == b""
        assert endpoint.call_json("prepare", INFO)["result"]["Ok"]["invert_left_y"]
        denied(lambda: sdk.service("settings/1/get"))
        image = {"width": 1, "height": 1, "sequence": 2, "timestamp_ns": 123,
                 "format": "Rgba8", "color": None, "planes": [{"offset": 0, "stride": 4}]}
        packet = json.dumps({"Cpu": image}).encode() + b"\nrgba"
        assert endpoint.call("stream.encoder", packet).endswith(b"\nxyz")
        denied(lambda: sdk.view_bytes("pixels"))
        assert endpoint.call("cleanup") == b""
    assert calls == ["session.application", "session.prepare", "session.service/settings/1/get",
                     "session.stream.install", "session.encoder.input", "session.encoder.submit",
                     "session.encoder.output", "worker.cleanup", "session.stream.install",
                     "worker.cleanup", "session.application", "session.application.cleanup"]
    print("session host services, transforms, lease expiry and scoped cleanup passed")


if __name__ == "__main__":
    if len(sys.argv) > 1:
        sdk = SDK(os.environ["STREAMING_ABI_LIBRARY"])
        with sdk.open("session", {"worker": True}, worker) as session:
            session.call("publish", sys.argv[1].encode())
    else:
        check_host_callbacks(SDK(os.environ["STREAMING_ABI_LIBRARY"]))
        for scoped in (False, True):
            check(scoped, "listener", "prepare")
            check(scoped, "frame", "plan")
            check(scoped, "processing", "input_plan")
