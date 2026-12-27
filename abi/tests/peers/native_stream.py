"""Exercise the paired C providers on each binding's opening thread."""
import json
from pathlib import Path


def native_stream(Scenario):
    package = str(Path("stream").resolve())
    data = Path("stream-data").resolve()
    data.mkdir(exist_ok=True)
    config = dict(id="org.example.stream", version="1.0.0", bundled_plugins=package)
    s = Scenario("native", dict(config, private_data=str(data)))
    s.peer("native.authorize", dict(config, contract="host-provider/1"), True)
    s.call("media.open", {"contract": "host-provider/1"}, 1)
    s.call("media.host.call", ["discover", []], b"found")
    s.peer("native.host.write", b"fo", True)
    s.peer("native.host.write", b"und", True)
    s.call("media.host.write", ["discover", []])
    s.peer("native.authorize", dict(config, contract="session-provider/1"), True)
    video = dict(width=1280, height=720, fps=60, profile="pyrowave10-hdr")
    s.call("media.host.authorize", {"address": "test", "app": "opaque/id"},
           {"video": video, "contacts": True})
    s.call("media.stream.now_us", result=int)

    def active():
        s.peer("native.stream.stopped", reply=False)

    active()  # viewer cancellation check
    active()  # native provider check
    s.call("media.stream.start", result=None)
    s.call("media.stream.pump", 0, 0)
    unit = bytes([1, 0, 3, 4])
    active()
    s.peer("native.stream.video", (dict(sequence=23, source_us=444, independent=True), unit), 1)

    def frame(raw):
        header, body = raw.split(b"\n", 1)
        meta = json.loads(header)
        received, assembled = meta.pop("receive_us"), meta.pop("reassembled_us")
        packets = [dict(size=2, flags=2), dict(size=2, flags=1)]
        return (body == unit and 0 <= received <= assembled and meta == dict(
            sequence=42, flags=3, rtp=123, source_us=1001, capture_host_us=901,
            critical_packets=1, packets=packets))

    active()
    s.peer("native.stream.frame", frame, 0)
    active()  # malformed map rejected before frame delivery
    for event, body in (("begin", b""), ("chunk", unit), ("end", b"")):
        active()
        audio = dict(encoding="pcm_s16le", event=event, channels=2, rate=48000,
                     frame_bytes=4, speaker_mask=3, record_bytes=len(body), offset=0)
        s.peer("native.stream.audio", (audio, body), 0)
    active()
    split = dict(encoding="application/octet-stream", event="chunk", descriptor="{ }",
                 channels=0, rate=0, frame_bytes=0, speaker_mask=0, record_bytes=6, offset=2)
    s.peer("native.stream.data", (split, unit), 1)
    active()
    s.peer("native.stream.feedback", [1, 2, 250], True)
    active()  # overlong pulse rejected before feedback delivery
    s.peer("native.stream.audio_clock", int,
           dict(position=45, time_us=1, rate=48000, discontinuity=9))
    s.peer("native.stream.discontinuity")
    s.call("media.stream.pump", 2, 2)
    s.call("media.stream.event", {"kind": "refresh"}, None)
    s.call("media.stream.pump", 1, 1)
    s.peer("native.stream.discontinuity")
    s.call("media.stream.stop", result=None)
    s.call("media.close", result=None)
    s.run(prefix=("media.host.", "media.stream."))
