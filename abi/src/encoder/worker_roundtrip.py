"""Linux integration fixture. Use the same C ABI on both sides of a worker."""
import array
import json
import os
from pathlib import Path
import socket
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "bindings/python"))
from streaming_sdk import SDK


def worker(sdk, callback):
    with sdk.open("encoder", {"provider": "ffmpeg"}) as backend:
        if not callback:
            backend.call("worker_publish")
            return
        methods = []

        def handle(method, data):
            operation = method.removeprefix("encoder.")
            methods.append(operation)
            # The provider callback uses a JSON unit for no arguments. A
            # direct call to the encoder endpoint takes a zero-byte request.
            if operation in {"enumerate", "poll", "output_due", "drain", "cleanup"}:
                assert data == b"null", (operation, data)
                data = b""
            answer = backend.call(operation, data)
            if operation == "cleanup":
                return b'{"Ok":null}'
            return answer

        with sdk.open("encoder", {"provider": "callback"}, handle) as endpoint:
            endpoint.call("worker_publish")
        assert methods.count("cleanup") == 2, methods
        assert {"probe", "open", "control", "submit", "poll", "output_due", "drain"} <= set(methods), methods


def stream(sdk, channels, diagnostics):
    with sdk.open("encoder") as helpers:
        config = helpers.call_json("config", {
            "codec": "H264", "width": 128, "height": 96,
            "frame_rate": {"numerator": 60, "denominator": 1},
            "bitrate_bps": 2_000_000, "input": {"Cpu": "Rgba8"},
        })
    def receive(method, payload):
        assert method == "encoder.diagnostic"
        json.loads(payload)
        return b""

    options = {"provider": "worker", "channels": channels, "diagnostics": diagnostics}
    with sdk.open("encoder", options, receive if diagnostics else None) as encoder:
        descriptor = json.loads(encoder.call("descriptor"))
        assert descriptor["id"] == "streaming.encoder"
        candidates = json.loads(encoder.call("enumerate"))["Ok"]
        assert any(c["id"] == "software" and "H264" in c["codecs"] for c in candidates)
        route = {"candidate": "software", "config": config}
        for op in ("probe", "handoff", "open"):
            reply = json.loads(encoder.call(op)) if op == "handoff" else encoder.call_json(op, route)
            assert reply == {"Ok": None}, reply
        control = encoder.call_json("control", "RequestKeyframe")
        assert control["result"] == {"Ok": "Applied"}, control
        picture = {"Cpu": {
            "width": 128, "height": 96, "format": "Rgba8", "sequence": 7,
            "timestamp_ns": 125, "planes": [{"offset": 0, "stride": 512}],
        }}
        packet = json.dumps(picture).encode() + b"\n" + bytes(range(256)) * 192
        receipt = json.loads(encoder.call("submit", packet))
        assert receipt["result"] == {"Ok": True}, receipt
        header, data = encoder.call("poll").split(b"\n", 1)
        meta = json.loads(header)["Output"]
        assert meta["sequence"] == 7 and meta["timestamp_ns"] == 125 and meta["keyframe"]
        assert data
        idle = encoder.call("poll")
        assert idle == b'"Pending"\n', idle
        ready = json.loads(encoder.call("output_due"))
        assert ready == {"Ok": False}, ready
        completion = encoder.call("drain")
        assert completion == b'"Complete"\n', completion
        encoder.call("shutdown")
        return data


def host(sdk, callback):
    grant, child_grant = socket.socketpair()
    media, child_media = socket.socketpair()
    control, stdio = socket.socketpair()
    with grant, child_grant, media, child_media, control, stdio:
        # Test-only launcher for our own executable. Production launchers retain
        # responsibility for operator approval, isolation and worker supervision.
        process = subprocess.Popen(
            [sys.executable, __file__, sys.argv[1], "--worker", callback],
            stdin=stdio, stdout=stdio, stderr=child_grant,
            env={**os.environ, "STREAMING_ENCODER_CHANNEL": "1", "STREAMING_SCOPED_CALLS": "0"},
        )
        try:
            stdio.close()
            child_grant.close()
            fds = array.array("i", [child_media.fileno()])
            grant.sendmsg([b"E"], [(socket.SOL_SOCKET, socket.SCM_RIGHTS, fds)])
            child_media.close()
            data = stream(sdk, {"control_fd": control.fileno(), "media_fd": media.fileno(),
                                "timeout_ms": 5000}, callback == "callback")
            result = process.wait(timeout=5)
            assert result == 0, result
            return data
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()


if __name__ == "__main__":
    sdk = SDK(sys.argv[1])
    if sys.argv[2:3] == ["--worker"]:
        worker(sdk, sys.argv[3] == "callback")
    else:
        direct = host(sdk, "direct")
        delegated = host(sdk, "callback")
        assert direct == delegated, "provider callbacks changed the encoded access unit"
        sys.stdout.buffer.write(direct)
