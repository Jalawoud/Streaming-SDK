"""Input fallback, local viewer decisions and borrowed frame delivery."""
import json
import os
from pathlib import Path
from struct import pack
import tomllib
from unittest.mock import patch


def _check_map(s, name, key, modifier):
    # Save the whole bundled table for a byte-for-byte fallback comparison.
    snapshot = None

    def bundled(data):
        nonlocal snapshot
        rows = json.loads(data)
        snapshot = data
        return (key in rows and modifier in rows and
                len({row[0] for row in rows}) == len(rows) and
                all(len(row) == len(key) and all(type(n) is int for n in row) for row in rows))

    s.call("bundled_" + name, result=bundled)
    s.call(name, result=lambda data: data == snapshot)


def _input(Scenario):
    s = Scenario("keymap")
    _check_map(s, "client", [4, 65], [228, 163])
    _check_map(s, "keys", [65, 4, 30], [163, 228, 97])
    s.call("vk", 4, 65)
    s.call("vk", 512, None)
    s.error("package.provider", "../file", diagnostic=b"invalid input provider identifier")
    s.call("package.provider", "core.sdl-desktop", None)
    s.call("package.provider_bytes", "core.sdl-desktop", b"")

    s.call("policy.prepare")
    s.call("policy.disconnect", 0x330, True)
    s.call("policy.disconnect", 0x320, False)
    # Start toggles mouse emulation only on release after a long hold.
    frame = dict(buttons=16, mapped=16, lx=7000, ly=-7000, enabled=True, mouse=False)
    motion = dict(x=0, y=0, hold=True, mouse=False, left=False, right=False, stats=False)
    s.call("policy.controller", frame, motion)
    s.call("policy.controller", dict(frame, held_ns=800000000, buttons=4096, mapped=4096),
           dict(motion, x=2, y=2, hold=False, mouse=True, left=True))
    s.call("policy.shortcut", ord("z"), ord("z"))
    s.call("policy.shortcut", ord("q"), None)
    s.call("policy.button", dict(which=1, swap=True), 3)
    s.call("policy.wheel", dict(value=-(2**31), reverse=True), 127)
    pcm = pack("<6h", -32768, 32767, 0, -1, 0, 0)
    packet = pack("<I", 42) + pcm
    s.error("policy.waveform", packet[:-1], diagnostic=b"expected at most 65535 stereo S16 frames")
    s.call("policy.waveform", packet, pcm)
    # The consumer must never consult the operator's signed module store.
    with patch.dict(os.environ):
        os.environ.pop("STREAMING_MODULES", None)
        s.run(subset=True)


def _viewer(Scenario):
    contract = dict(provider="studio", feature="review", client="core.review", version=2,
                    namespace="review")
    s = Scenario("viewer", dict(contract=contract, hooks=["filter", "pass"]))
    manifest = Path(__file__).resolve().parents[3] / "runtime/Cargo.toml"
    s.call("runtime.version", result=tomllib.loads(manifest.read_text())["package"]["version"])
    feature = dict(provider="studio", id="review", client="core.review", version=2, capability="mix")
    action = dict(id="listen", label="Review the mix", target="mix", primary=True,
                  focused=False, port=None, preference=None)
    menu = dict(contract=contract, source="mix", actions=[action], message="", configure=False)
    # Mismatched ads never reach the peer. A matched peer still cannot offer
    # an executable action without local settings.
    s.call("actions.describe", dict(feature=dict(feature, version=1), settings={}), None)
    s.peer("viewer.actions.describe", dict(feature=feature, settings=None), menu)
    s.error("actions.describe", dict(feature=feature), 2, b"invalid or mismatched local action menu")
    request = dict(feature=feature, settings={})
    s.peer("viewer.actions.describe", request, menu)
    s.call("actions.describe", request, menu)

    original, edited = b"\x80\0\xff", b"\0\n\xff"
    s.peer("viewer.hook.filter", original, b"\0")
    s.call("present", original, b"\0")
    s.peer("viewer.hook.filter", original, b"\x04")
    s.error("present", original, 2, b"invalid presentation outcome")
    s.peer("viewer.hook.filter", original, b"\3" + edited)
    s.peer("viewer.hook.pass", edited, b"\2")
    s.peer("viewer.present", edited, b"\1")
    s.call("present", original, b"\1")
    s.run(subset=True)


def _record(now, sequence, rtp, index):
    # RTP uses network order. The NV header describes three data shards with
    # two critical records and a 12-byte final record.
    timing = pack("<QQ", now, now + 1)
    network = pack(">BBHI8x", 0x90, 0, 3 * sequence + index, rtp)
    nv = pack("<4xIBB2xI", sequence, [5, 1, 3][index], 0x80, (3 << 22) | (index << 12))
    header = pack("<BHBHH", 1, 0, 2, 12, 2) if index == 0 else b""
    return timing + network + nv + header.ljust(240, bytes([160 + index]))


def _borrowed(Scenario):
    s = Scenario("transport", dict(framing=1, packet_size=256))
    frame = dict(sequence=7, rtp=90000, receive_us=100, reassembled_us=100, source_us=0,
                 capture_host_us=0, processing=0, independent=True, critical=2, offset=0,
                 length=484, packets=[[232, 2], [240, 2], [12, 2]])
    s.peer("transport.start", dict(start=7, rtp=90000))
    s.call("video.push_borrowed", _record(100, 7, 90000, 0))
    s.call("video.push_borrowed", _record(100, 7, 90000, 1))
    s.peer("transport.frame", frame)
    s.call("video.push_borrowed", _record(100, 7, 90000, 2))

    # A bad acknowledgement leaves the first shard consumed. The next shard
    # completes the critical prefix, so expiry can emit a frame with a lost tail.
    s.peer("transport.start", dict(start=8, rtp=90090), b"\1")
    s.error("video.push_borrowed", _record(200, 8, 90090, 0),
            diagnostic=b"expected empty transport acknowledgement")
    s.call("video.push_borrowed", _record(200, 8, 90090, 1))
    s.call("video.expire_borrowed", pack("<Q", 1399))
    s.call("video.first", result=[8, 90090])
    s.peer("transport.frame", dict(frame, sequence=8, rtp=90090, source_us=1000,
                                   receive_us=200, reassembled_us=1400,
                                   packets=[[232, 2], [240, 2], [12, 1]]))
    s.call("video.expire_borrowed", pack("<Q", 1400))
    s.call("video.first", result=None)
    s.run(subset=True)


def run(Scenario):
    _input(Scenario)
    _viewer(Scenario)
    _borrowed(Scenario)
