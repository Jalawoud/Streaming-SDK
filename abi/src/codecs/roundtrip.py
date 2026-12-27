"""Qualify software scaling and decoding through the Python binding and C ABI."""

import json
from pathlib import Path
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "bindings/python"))
from streaming_sdk import SDK


def encode(sdk, codec):
    with sdk.open("encoder", {"provider": "ffmpeg", "backends": ["software"]}) as encoder:
        catalog = json.loads(encoder.call("enumerate"))["Ok"]
        assert len(catalog) == 1 and catalog[0]["id"] == "software"
        assert codec in catalog[0]["codecs"], catalog
        config = encoder.call_json("config", {
            "codec": codec, "width": 320, "height": 240, "bitrate_bps": 4_000_000,
            "frame_rate": {"numerator": 60, "denominator": 1}, "input": {"Cpu": "Bgra8"},
        })
        route = {"candidate": "software", "config": config}
        for method in ("probe", "open"):
            reply = encoder.call_json(method, route)
            assert reply == {"Ok": None}, reply
        control = encoder.call_json("control", "RequestKeyframe")
        expected = "Unsupported" if codec == "Av1" else "Applied"
        assert control["result"] == {"Ok": expected}, control
        if expected == "Unsupported":
            assert control["decision"]["explanation"]["reason"], control
        header = {"Cpu": {
            "width": 640, "height": 480, "format": "Bgra8", "sequence": 77,
            "timestamp_ns": 1_000, "planes": [{"offset": 0, "stride": 640 * 4}],
        }}
        red = bytes((0, 0, 255, 255)) * (640 * 240)
        blue = bytes((255, 0, 0, 255)) * (640 * 240)
        packet = json.dumps(header).encode() + b"\n" + red + blue
        receipt = json.loads(encoder.call("submit", packet))
        assert receipt["result"] == {"Ok": True}, receipt
        deadline = time.monotonic() + 10
        output = None
        while time.monotonic() < deadline:
            header, data = encoder.call("drain").split(b"\n", 1)
            state = json.loads(header)
            if state == "Complete":
                break
            if state == "Pending":
                time.sleep(0.001)
                continue
            meta = state["Output"]
            assert meta["sequence"] == 77 and meta["timestamp_ns"] == 1_000 and meta["keyframe"]
            assert output is None and data
            output = data
        else:
            raise TimeoutError("encoder did not complete its drain")
        assert output
        encoder.call("cleanup")
        return output


def main():
    sdk = SDK(sys.argv[1])
    with sdk.open("codecs") as codecs:
        for codec, format_name in (("H264", "h264"), ("Hevc", "hevc"), ("Av1", "obu")):
            unit = encode(sdk, codec)
            if codec == "Av1":
                assert codecs.call("av1_access_unit_is_framed", b"\x01" + unit) == b"true"
            ppm = subprocess.run(
                ["ffmpeg", "-v", "error", "-f", format_name, "-i", "pipe:0",
                 "-frames:v", "1", "-c:v", "ppm", "-f", "image2pipe", "pipe:1"],
                input=unit, stdout=subprocess.PIPE, timeout=10, check=True,
            ).stdout
            magic, dimensions, depth, decoded = ppm.split(b"\n", 3)
            assert (magic, dimensions, depth) == (b"P6", b"320 240", b"255")
            assert len(decoded) == 320 * 240 * 3
            top, bottom = decoded[:320 * 110 * 3], decoded[-320 * 110 * 3:]
            assert min(top[::3]) > 220 and max(top[2::3]) < 35
            assert min(bottom[2::3]) > 220 and max(bottom[::3]) < 35
            assert max(decoded[1::3]) < 35
            print(f"{codec} {len(unit)} encoded bytes, 320x240 RGB, both colors verified")


if __name__ == "__main__":
    main()
