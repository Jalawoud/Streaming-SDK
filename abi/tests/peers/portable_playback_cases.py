"""Linked portable providers and headless software playback."""
from hashlib import sha256
import json
import os
from pathlib import Path
import re
from tempfile import TemporaryDirectory
from unittest.mock import patch

from session_cases import STREAM


# FFmpeg H.264 -> yuv420p, passthrough frame rate.
DECODED = b"662d7b72e91df87467c46ba7d543d32dec9f7b2c09478b3a8048f3ec3eb96a52"


def linked(Scenario, *, include_library=False):
    # A linked factory and an initialized table receive the same requests
    # as the standalone listener in tests/portable.
    phase = dict(interface="example.session", major=1, operation="phase")
    query = json.dumps(dict(phase, capacity=1)).encode() + b"\n"
    flags = dict(prepare=True, event=True, invoke=True, observe=False)
    done = dict(action="fulfilled", value=None)
    bindings = [("create", "portable.factory", "linked"),
                ("attach_table", "portable.table", "linked")]
    if include_library:
        bindings.append(("load", "portable.library", "approved"))
    for method, source, name in bindings:
        s = Scenario("portable", dict(invoke=[phase]), peer=False)
        s.call(method, name, dict(result=dict(done, value=flags), rollback=None))
        s.call("capabilities", result=flags)
        s.call("invoke", query, (dict(done, value=1), b"\0"))
        s.call("event", dict(stream=STREAM, phase=3), done)
        s.call("invoke", query, (dict(done, value=1), b"\3"))
        s.call("close", result=done)
        s.run(subset=True, resources=source)


def playback(Scenario, root):
    # The first three complete access units are the smallest changing clip.
    sweep = Path(__file__).resolve().parents[3] / "runtime/assets/sweep-720p.h264au"
    clip = root / "short.h264au"
    data = sweep.read_bytes()
    end = 0
    for _ in range(3):
        end += 4 + int.from_bytes(data[end:end + 4], "big")
    clip.write_bytes(data[:end])
    private, bundled = root / "data", root / "plugins"
    private.mkdir()
    bundled.mkdir()
    config = dict(name="Headless viewer", id="org.example.playback",
                  private_data=str(private), bundled_plugins=str(bundled))
    s = Scenario("client", config, peer=False)
    for method, request in (("play_fixture", str(clip)), ("play_fixture_bytes", data[:end])):
        s.call("fixture_options", dict(decoder="software"), None)
        s.call(method, request, None)

    def frames(raw):
        # The SDK and the binding may flush stdout in different orders.
        reports = re.findall(rb"\[display\] .*?offline fixture stopped: decoder and SDL window released\n",
                             raw, re.S)
        assert len(reports) == 2, raw[:1024]
        for report in reports:
            assert b"SDL window initialized (dummy, software renderer)" in report
            assert b"video totals: access units 3, decoded 3, submitted 3" in report
            assert b"canonical planar SHA-256: " + DECODED in report
            assert b"renderer input YUV420P SHA-256: " + DECODED in report
            raw = raw.replace(report, b"", 1)
        return raw

    with patch.dict(os.environ, SDL_VIDEODRIVER="dummy", SDL_AUDIODRIVER="dummy",
                    SDL_RENDER_DRIVER="software"):
        for key in ("STREAMING_MODULES", "STREAMING_MODULAR_CLIENT"):
            os.environ.pop(key, None)
        s.run(subset=True, stdout=frames)
        callbacks(Scenario, config, data[:end])


def transcript(raw):
    # Native diagnostics share stdout with the binding. Buffered C writes
    # can put a complete diagnostic inside a frame. Remove each exactly once
    # before checking lengths, content digests and callback order.
    for line in (
        rb"first video access unit at [0-9]+ ms \(sequence 0, RTP 0, source 0 us, local handoff age [0-9]+ ms\)",
        rb"first decoded planar frame at [0-9]+ ms",
        rb"first renderer submit returned at [0-9]+ ms \(no display timestamp\)",
        rb"first submitted frame with changed luma at [0-9]+ ms",
        b"video totals: access units 3, decoded 3, submitted 3",
        b"submitted luma changes: 2",
        b"canonical planar SHA-256: " + DECODED,
        b"renderer input YUV420P SHA-256: 0dc91335c0be15a1b4d57d99c63c939ee3c90f1e2074ed1c58cf8af733b44b90",
        b"offline fixture stopped: decoder and SDL window released",
    ):
        raw, count = re.subn(line + b"\n", b"", raw)
        assert count == 1, (line, count)
    return raw


def callbacks(Scenario, config, sample, *, clip=None):
    s = Scenario("client", dict(config, linked=dict(filter=True, renderer=True)))
    s.call("fixture_options", dict(decoder="software", managed_plugins=True), None)
    size = dict(width=1280, height=720, fps=60, format=1)
    s.peer("client.filter.open", dict(size, flags=0))
    s.peer("client.renderer.open", dict(size, flags=2 | 4))  # V-Sync and pacing
    # SHA-256 of each 1280x720 YUV420P frame independently decoded by FFmpeg.
    for index, digest in enumerate((
        "74576d36b72fe8d8f0058d0249efd4a6eb39c70cc64d0b0370249f78a845d18d",
        "11e800eecde4baebc09a7d3c0a18b05a2e963bc98ff7a8361629e3cf957c7138",
        "b15dd9ea1048ed538d969915fc400f5fbbdb8d20ce111c3c8cdc34b70589ebf1",
    )):
        frame = bytes([40 + 80 * index]) * (1280 * 720) + b"\x80" * (640 * 720)
        s.peer("client.filter.frame", lambda b, d=digest: sha256(b).hexdigest() == d, frame)
        s.peer("client.renderer.frame", lambda b, expected=frame: b == expected)
    s.peer("client.renderer.close")
    s.peer("client.filter.close")
    if clip is None:
        s.call("play_fixture_bytes", sample, None)
    else:
        assert clip.read_bytes() == sample
        s.call("play_fixture", str(clip), None)
    s.run(subset=True, stdout=transcript)


def run(Scenario):
    linked(Scenario)
    with TemporaryDirectory(dir=Path.cwd()) as root:
        playback(Scenario, Path(root))
