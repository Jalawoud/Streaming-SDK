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


def worker(sdk):
    with sdk.open("encoder", {"provider": "ffmpeg"}) as backend:
        backend.call("worker_publish")


def stream(sdk, channels):
    with sdk.open("encoder") as helpers:
        config = helpers.call_json("config", {
            "codec": "H264", "width": 128, "height": 96,
            "frame_rate": {"numerator": 60, "denominator": 1},
            "bitrate_bps": 2_000_000, "input": {"Cpu": "Rgba8"},
        })
    with sdk.open("encoder", {"provider": "worker", "channels": channels}) as encoder:
        descriptor = encoder.call_json("descriptor", None)
        assert descriptor["id"] == "vibeshine.encoder"
        candidates = encoder.call_json("enumerate", None)["Ok"]
        assert any(c["id"] == "software" and "H264" in c["codecs"] for c in candidates)
        route = {"candidate": "software", "config": config}
        for op, body in (("probe", route), ("handoff", None), ("open", route)):
            reply = encoder.call_json(op, body)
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
        completion = encoder.call("drain")
        assert completion == b'"Complete"\n', completion
        encoder.call("shutdown")
        return data


def host(sdk):
    grant, child_grant = socket.socketpair()
    media, child_media = socket.socketpair()
    control, stdio = socket.socketpair()
    with grant, child_grant, media, child_media, control, stdio:
        # Test-only launcher for our own executable. Production launchers retain
        # responsibility for operator approval, isolation and worker supervision.
        process = subprocess.Popen(
            [sys.executable, __file__, sys.argv[1], "--worker"],
            stdin=stdio, stdout=stdio, stderr=child_grant,
            env={**os.environ, "VIBESHINE_ENCODER_CHANNEL": "1", "VIBESHINE_SCOPED_CALLS": "0"},
        )
        try:
            stdio.close()
            child_grant.close()
            fds = array.array("i", [child_media.fileno()])
            grant.sendmsg([b"E"], [(socket.SOL_SOCKET, socket.SCM_RIGHTS, fds)])
            child_media.close()
            data = stream(sdk, {"control_fd": control.fileno(), "media_fd": media.fileno(),
                                "timeout_ms": 5000})
            result = process.wait(timeout=5)
            assert result == 0, result
            sys.stdout.buffer.write(data)
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()


if __name__ == "__main__":
    (worker if sys.argv[2:] == ["--worker"] else host)(SDK(sys.argv[1]))
