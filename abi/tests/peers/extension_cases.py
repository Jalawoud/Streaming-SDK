"""Host lifecycle, provider transformations and settings-backed stages."""
import json
import os
from pathlib import Path
from struct import pack


STREAM = dict(session_id=8, generation=1, resuming=False, app_id=3, width=2, height=2,
              fps=60, bitrate_bps=8000000, codec="H264", bit_depth="Eight", chroma="Yuv420",
              hdr_requested=False, audio=True, audio_duration_ms=5, controller=True,
              haptics_pcm=False)
PLAN = dict(prefer_encoder=None, rumble_percent=None, haptics_percent=None,
            stick_deadzone=None, invert_left_y=None, invert_right_y=None)
BEGIN = dict(session_id=8, plan=PLAN, prefer_encoder=None)


def _lifecycle(Scenario):
    # The synchronous monitor records the same phases as the listener mailbox.
    # Count revisions to check duplicate suppression without scheduling races.
    s = Scenario("extensions", dict(monitor=True, application_hooks=["launch"],
                                    input_hooks=[dict(name="mapping", scoped=True)]))
    s.call("is_empty", result=False)
    s.error("application", ["starting"], diagnostic=b"no active generation")
    s.peer("extensions.input.open/mapping", STREAM)
    s.call("begin", dict(stream=STREAM, remaining_ms=500), BEGIN)
    s.call("info", result=STREAM)
    s.call("plan", result=PLAN)
    s.call("activate", result=None)
    s.call("connected", result=None)
    s.peer("extensions.application.open/launch", STREAM)
    s.call("application", ["starting", "running"], None)
    running = dict(revision=5, active=dict(stream=STREAM, phase="connected"),
                   paused=None, application="running")
    s.call("monitor", result=running)
    s.call("application", ["running", "running"], None)
    s.call("monitor", result=running)

    key = dict(Key=dict(usage=5, pressed=True))
    mapped = dict(Key=dict(usage=6, pressed=True))
    s.peer("extensions.input/mapping", key, mapped)
    s.call("input", key, mapped)
    feedback = [dict(pad=0, effect=dict(Rumble=dict(low=70, high=100)))]
    reduced = [dict(pad=0, effect=dict(Rumble=dict(low=35, high=50)))]
    s.peer("extensions.feedback/mapping", feedback, reduced)
    s.call("feedback", feedback, reduced)

    s.peer("extensions.input.close/mapping", STREAM)
    s.call("pause", result=None)
    s.call("monitor", result=dict(running, revision=6, active=None, paused=STREAM))
    resume = dict(STREAM, resuming=True, generation=2)
    s.error("begin", dict(stream=dict(resume, session_id=9), remaining_ms=500),
            diagnostic=b"resume the retained session or release it first")
    s.peer("extensions.input.open/mapping", resume)
    s.call("begin", dict(stream=resume, remaining_ms=500), BEGIN)
    s.call("activate", result=None)
    s.call("connected", result=None)
    s.call("application", ["running", "exited"], None)
    s.call("monitor", result=dict(running, revision=10, application="exited",
                                  active=dict(stream=resume, phase="connected")))
    # The application belongs to the original launch, input to the new attempt.
    s.peer("extensions.application.close/launch", STREAM)
    s.peer("extensions.input.close/mapping", resume)
    s.call("release", result=None)
    s.call("monitor", result=dict(revision=11, active=None, paused=None, application=None))
    s.run(subset=True)


def _observers(s, source):
    config = Path("extension-observers.json").resolve()
    config.write_text('{"hooks":[]}', encoding="utf-8")
    path = str(config)
    s.call("observers.packages", path, [])
    s.call("observers.load_plain", path, 0)
    s.call("observers.is_empty", result=True)
    s.call("observers.close", result=None)
    s.call("observers.load_configured", dict(path=path, owner="camera", settings=True), 0)
    s.call("observers.len", result=0)
    for event in (dict(stage="before"), dict(stage="after", result=dict(status="no_frame"))):
        s.call("observers.observe", dict(attempt=1, source=source, event=event), 0)
    s.call("observers.close", result=None)
    s.call("observers.load", path, 0)


def _media(Scenario):
    s = Scenario("extensions", dict(media_hooks=[dict(name="filter", scoped=True)]))
    source = dict(connector=1)
    if os.name != "nt":
        _observers(s, source)
    stacks = ["audio", "encoder", "capture"]
    for name in stacks:
        s.peer(f"extensions.{name}.open/filter", STREAM)
    s.call("begin", dict(stream=STREAM, remaining_ms=500), BEGIN)
    if os.name != "nt":
        s.call("observers.append", source, None)
        s.error("observers.append", source, diagnostic=b"load observers first")
    s.peer("extensions.acquire", b"poll")
    s.call("capture", b"poll", False)

    prefix = pack("<Q", 7)
    s.call("audio")
    s.peer("extensions.audio/filter", prefix + b"\xf8\xff\xfe", b"\xf8\0\xfe")
    s.call("audio", prefix + b"\xf8\xff\xfe", prefix + b"\xf8\0\xfe")

    frame = dict(Cpu=dict(width=2, height=2, sequence=7, timestamp_ns=22, format="Rgba8",
                          color=None, planes=[dict(offset=0, stride=8)]))
    header = json.dumps(frame, separators=(",", ":")).encode() + b"\n"
    pixels = bytes(range(16))
    changed = pixels[:-1] + b"\xff"
    unit = (b'{"Output":{"sequence":7,"timestamp_ns":22,"keyframe":true,'
            b'"after_reference_invalidation":false,"pyrowave":null}}\n\0\0\1\x65\x80')
    batch = pack("<I", len(unit)) + unit
    s.peer("extensions.encoder/filter", (frame, pixels), header + changed)
    s.peer("extensions.encode", (frame, changed), batch)
    s.peer("extensions.encoded/filter", batch, batch[:-1] + b"\x81")
    s.call("encoder", header + pixels, batch[:-1] + b"\x81")
    for name in reversed(stacks):
        s.peer(f"extensions.{name}.close/filter", STREAM)
    s.call("finish", result=None)
    s.run(subset=True)


def _stage(Scenario):
    s = Scenario("extensions")
    disabled = dict(revision=1, values=dict(enabled=False))
    enabled = dict(revision=2, values=dict(enabled=True))
    idle = dict(active=[], skipped=[], last=None)
    active = dict(idle, active=[["gain", 2]])
    s.call("stage.register", dict(id="gain", title="Gain"), disabled)
    s.call("stage.open", result=idle)
    s.call("stage.save", dict(id="gain", revision=1, values=enabled["values"]), enabled)
    s.error("stage.save", dict(id="gain", revision=1, values=disabled["values"]), code=2)
    s.call("stage.snapshot", "gain", enabled)
    # The current stack keeps its frozen settings until it reopens.
    s.call("stage.process", b"before", b"before")
    s.peer("extensions.open/gain", enabled)
    s.call("stage.open", result=active)
    completion = b'{"result":{"Ok":null},"decision":{"disposition":"Fulfilled"}}\n'
    s.peer("extensions.process/gain", b"\0\x01\x7f", completion + b"\0\x02\xfe")
    s.call("stage.process", b"\0\x01\x7f", b"\0\x02\xfe")
    s.call("stage.status", result=dict(active, last=dict(decision=dict(disposition="Fulfilled"))))
    s.peer("extensions.close/gain")
    s.call("stage.close", result=None)
    s.error("stage.process", b"closed", diagnostic=b"open stage first")
    s.run(subset=True)


def run(Scenario):
    _lifecycle(Scenario)
    _media(Scenario)
    _stage(Scenario)
