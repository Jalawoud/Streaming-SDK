"""Synthetic desktop providers. No native display, audio device or codec required."""
import json
from struct import pack


PIXELS = bytes(range(256)) * 16
KIND = {"Cpu": "Rgba8"}


def _picture(seq=7, stamp=1000, pixels=PIXELS):
    return ({"Cpu": dict(width=32, height=32, sequence=seq, timestamp_ns=stamp,
                         format="Rgba8", color=None, planes=[dict(offset=0, stride=128)])},
            pixels)


def _packet(header, data):
    return json.dumps(header, separators=(",", ":")).encode() + b"\n" + data


def _metadata(seq=7, stamp=1000):
    return dict(sequence=seq, timestamp_ns=stamp, dimensions=[32, 32], kind=KIND)


def _timeline(Scenario):
    s = Scenario("desktop", {"cleanup": True})
    raw = _packet(*_picture())
    mapped = PIXELS[::-1]
    s.peer("desktop.capture.init")
    s.call("capture.start", dict(init=True, map=True, sequence_offset=2), None)
    # Reject a truncated replacement, then deliver a converted picture on retry.
    s.peer("desktop.capture", reply=raw)
    s.peer("desktop.capture.map", _picture(), b"\x02bad")
    s.error("capture", code=2)
    s.error("inspect", diagnostic=b"no staged frame")
    s.peer("desktop.capture", reply=raw)
    s.peer("desktop.capture.map", _picture(), b"\x02" + _packet(*_picture(pixels=mapped)))
    s.peer("desktop.accept", _picture(9, 1000, mapped), b"\x01")
    s.call("first.accept", result=_metadata(9))
    s.error("request", diagnostic=b"previous frame or request still staged")
    s.peer("desktop.inspect", _picture(9, 1000, mapped), b"ok\0")
    s.call("inspect", result=b"ok\0")
    s.call("take", result=_picture(9, 1000, mapped))
    s.peer("desktop.capture.cleanup")
    s.call("capture.retire", result=None)
    s.error("request.wake", diagnostic=b"start capture first")

    # A fresh producer starts from seven but cannot rewind the desktop timeline.
    s.peer("desktop.capture", reply=raw)
    s.peer("desktop.capture.cleanup")
    s.call("capture.sample", {}, result=_metadata(10, 1001))
    s.call("discard", result=None)
    s.error("stage", raw[:-1])
    s.call("stage", raw, _metadata(11, 1002))
    s.call("discard", result=None)
    s.call("stage.try", raw, None)
    s.error("wait.wake", diagnostic=b"wake notification not requested")
    s.call("wait", result=_metadata(12, 1003))
    s.call("discard", result=None)
    s.call("stage.wake", raw, None)
    s.call("wait.wake", result=_metadata(13, 1004))
    s.call("discard", result=None)
    s.call("stage.try", raw, None)
    s.call("wait.blocking", result=_metadata(14, 1005))
    s.error("try_wait", diagnostic=b"no pending request")
    s.call("take", result=_picture(14, 1005))
    s.run(subset=True)


def _cadence(Scenario):
    options = dict(peer_clock=True, peer_retain=True)
    s = Scenario("desktop")
    s.error("capture.start", options, diagnostic=b"cadence callbacks require repeat_ns")
    s.run(subset=True)
    s = Scenario("desktop", {"repeat_ns": 10})
    s.error("capture.sample", options, diagnostic=b"worker options on synchronous sample")
    s.call("capture.start", options, None)
    raw = _packet(*_picture())

    def sample(now, fresh=False):
        s.peer("desktop.capture", reply=raw if fresh else b"")
        s.peer("desktop.capture.clock", reply=pack("<Q", now))

    sample(1000, True)
    s.peer("desktop.capture.retain", _picture(), b"\1")
    s.call("capture", result=_metadata())
    s.call("discard", result=None)
    sample(1009)
    s.call("capture", result=None)
    sample(1010)
    s.peer("desktop.capture.retain", _picture(8, 1010), b"")
    s.call("capture", result=_metadata(8, 1010))
    s.call("take", result=_picture(8, 1010))
    sample(1020)
    s.call("capture", result=None)
    # An invalid grant cannot replace the current picture or enable replay.
    sample(1030, True)
    s.peer("desktop.capture.retain", _picture(), b"\2" + _packet(*_picture(seq=9)))
    s.call("capture", result=_metadata(9, 1011))
    s.call("discard", result=None)
    sample(1040)
    s.call("capture", result=None)
    # A backwards clock disarms a pending repeat. A fresh sample can recover.
    sample(1050, True)
    s.peer("desktop.capture.retain", _picture(), b"\1")
    s.call("capture", result=_metadata(10, 1012))
    s.call("discard", result=None)
    sample(1000)
    s.call("capture", result=None)
    sample(1060)
    s.call("capture", result=None)
    sample(1070, True)
    s.peer("desktop.capture.retain", _picture(), b"\2" + raw)
    s.call("capture", result=_metadata(11, 1013))
    s.call("discard", result=None)
    sample(1080)
    s.peer("desktop.capture.retain", _picture(8, 1080))
    s.call("capture", result=_metadata(12, 1080))
    s.call("take", result=_picture(12, 1080))
    s.call("capture.retire", result=None)
    s.run(subset=True)


def _workers(Scenario):
    s = Scenario("desktop")
    for layer in ("session", "input", "audio", "video", "service"):
        s.peer(f"desktop.{layer}.init")
        s.call(f"{layer}.init", result=None)
    stream = dict(session_id=1, generation=4, resuming=False, app_id=3, width=640, height=480,
                  fps=60, bitrate_bps=1000000, codec="H264", bit_depth="Eight", chroma="Yuv420",
                  hdr_requested=False, audio=True, audio_duration_ms=5, controller=True,
                  haptics_pcm=False)
    s.peer("desktop.session.prepare", stream, {"rumble_percent": 60})
    s.call("session.prepare", stream, dict(prefer_encoder=None, rumble_percent=60,
                                           haptics_percent=None, stick_deadzone=None,
                                           invert_left_y=None, invert_right_y=None))
    event = dict(stream=stream, phase="connected")
    s.peer("desktop.session.event", event)
    s.call("session.event", event, None)
    key = {"Key": {"usage": 4, "pressed": True}}
    s.peer("desktop.input.apply", key)
    s.call("input.apply", key, None)
    feedback = [dict(pad=0, effect={"Rumble": dict(low=65535, high=1100)})]
    s.peer("desktop.input.feedback", reply=feedback)
    s.call("input.feedback", result=feedback)
    # A sequence without payload is invalid. The next packet remains usable.
    timeout = pack("<Q", 5000000)
    s.peer("desktop.audio.packet", timeout, pack("<Q", 6))
    s.error("audio.packet", 5000000, code=2)
    packet = pack("<Q", 7) + b"\xf8\xff\xfe"
    s.peer("desktop.audio.packet", timeout, packet)
    s.call("audio.packet", 5000000, packet)
    s.error("audio.start", code=4, diagnostic=b"audio queue is full")
    s.call("audio.retire_async", result=None)
    s.error("audio.cancel", diagnostic=b"no pending audio startup")
    s.error("audio.ready", diagnostic=b"no pending audio startup")
    frame = _packet(*_picture())
    s.peer("desktop.video.encode", _picture(), b"\0\0\1\x65\xff")
    s.call("video.encode", frame, b"\0\0\1\x65\xff")
    s.call("video.close", result=None)
    s.error("video.encode", frame, diagnostic=b"start video first")
    s.call("video.start", result=None)
    s.peer("desktop.video.encode", _picture())
    s.call("video.encode", frame)
    s.call("video.close", result=None)
    s.peer("desktop.service.authorize", b"denied", b"\0")
    s.error("service.reserve", b"denied", code=2, diagnostic=b"service not authorized")
    for method in ("reserve", "ready", "slot", "invoke"):
        request = method.encode() + b"\0\xff"
        if method == "reserve":
            s.peer("desktop.service.authorize", request, b"\1")
        s.peer("desktop.service.invoke", request, request[::-1])
        s.call(f"service.{method}", request, request[::-1])
    s.call("layers.close", result=None)
    # Reject unsafe structured diagnostics, then check the bounded logger redacts the reason.
    warning = dict(warning="Provider cleanup was incomplete", operation="provider.cleanup",
                   reason="The provider supplied no log-safe cleanup reason", action="Degrade",
                   outcome="The owner continues retirement", audit_id=None)
    unsafe = "Busy provider\nsecond line"
    s.error("cleanup.enqueue", dict(warning, reason=unsafe), code=2)
    s.peer("desktop.cleanup.warning", warning)
    s.call("cleanup.warn", unsafe, None)
    s.call("input.start", result=None)
    s.peer("desktop.input.feedback", reply=[])
    s.call("input.feedback", result=[])
    s.call("layers.close", result=None)
    s.run(subset=True)


def _encoder(Scenario):
    s = Scenario("desktop", {"timeout_ms": 3000})
    config = dict(width=32, height=32, frame_rate=dict(numerator=60, denominator=1),
                  bitrate_bps=2000000, codec="H264", bit_depth="Eight", chroma="Yuv420",
                  color=dict(space="Bt709", range="Limited", hdr=None), slices_per_frame=1,
                  max_reference_frames=0, intra_refresh=False, low_latency=True,
                  adapter=None, input=KIND, pyrowave=None, tuning={})
    route = dict(candidate="software", config=config)
    candidate = dict(id="software", name="Synthetic", hardware=False,
                     codecs=["H264"], inputs=[KIND])
    ok = {"Ok": None}
    fulfilled = {"disposition": "Fulfilled"}
    selected = "callback/software"
    s.call("capture.start", {}, None)
    s.peer("desktop.capture", reply=_packet(*_picture()))
    s.call("first", result=_metadata())
    s.peer("encoder.enumerate", None, {"Ok": [candidate]})
    s.peer("encoder.probe", route, ok)
    s.peer("encoder.cleanup", None, ok)
    s.peer("encoder.open", route, ok)
    s.call("encoder.start", dict(provider="callback", config=config), selected)
    s.call("encoder.selected", result=selected)
    s.peer("encoder.control", "RequestKeyframe", dict(result={"Ok": "Applied"}, decision=fulfilled))
    s.call("encoder.control", "RequestKeyframe", "Applied")

    def output(seq):
        header = dict(sequence=seq, timestamp_ns=1000 + seq - 7, keyframe=True,
                      after_reference_invalidation=False, pyrowave=None)
        return _packet({"Output": header}, b"\0\0\1\x65" + bytes([seq]))

    def record(unit):
        return pack("<I", len(unit)) + unit

    # First frame, custom qualification and one buffered frame awaiting drain.
    for seq, method in enumerate(("qualify", "qualify.with", "submit"), start=7):
        frame = _picture(seq, 1000 + seq - 7)
        if seq != 7:
            s.peer("desktop.capture", reply=_packet(*frame))
            s.call("capture", result=_metadata(seq, 1000 + seq - 7))
        if method == "qualify.with":
            s.peer("desktop.enqueue", frame, b"\1")
        s.peer("encoder.submit", frame, dict(result={"Ok": True}, decision=fulfilled))
        if method != "submit":
            s.peer("encoder.poll", None, output(seq))
        s.peer("encoder.poll", None, b'"Pending"\n')
        if method == "submit":
            s.peer("encoder.output_due", None, {"Ok": False})
        s.call(method, result=b"" if method == "submit" else record(output(seq)))
    s.peer("encoder.poll", None, b'"Pending"\n')
    s.peer("encoder.output_due", None, {"Ok": False})
    s.call("poll")
    s.error("drain", diagnostic=b"retire capture and consume frames first")
    s.call("capture.retire_async", result=None)
    s.peer("encoder.drain", None, output(9))
    s.peer("encoder.drain", None, b'"Complete"\n')
    s.call("drain", result=record(output(9)))
    s.peer("encoder.cleanup", None, ok)
    s.call("encoder.close", result=None)
    s.error("encoder.selected", diagnostic=b"start encoder first")
    s.call("stopped", result=False)
    s.call("audit", result=[])
    s.run(subset=True)


def run(Scenario):
    _timeline(Scenario)
    _cadence(Scenario)
    _workers(Scenario)
    _encoder(Scenario)
