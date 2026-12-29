"""Cross-binding checks for stream lifetimes and client protocol delivery."""
import json
import os
from struct import pack


STREAM = {
    "session_id": 41, "generation": 4, "resuming": False, "app_id": 3,
    "width": 640, "height": 480, "fps": 60, "bitrate_bps": 1000000,
    "codec": "H264", "bit_depth": "Eight", "chroma": "Yuv420",
    "hdr_requested": False, "audio": True, "audio_duration_ms": 5,
    "controller": True, "haptics_pcm": False,
}


def ok(value):
    return {"result": {"Ok": value}, "decision": {"disposition": "Fulfilled"}}


def prepare(s, stream):
    plan = {"prefer_encoder": None, "stick_deadzone": 1024, "rumble_percent": 50,
            "haptics_percent": None, "invert_left_y": False, "invert_right_y": None}
    s.peer("session.prepare", stream, ok(plan))
    s.peer("session.stream.install", stream)
    s.call("prepare", stream, ok(plan))


def event(s, stream, phase):
    message = {"stream": stream, "phase": phase}
    s.peer("session.event", message, ok(None))
    s.call("event", message, ok(None))


def session(Scenario):
    s = Scenario("session", {
        "application": True, "stream_context": True, "cleanup": True,
        "input": True, "feedback": True, "observe": ["raw", "video", "opus"],
        "invoke": [{"interface": "player.control", "major": 2, "operation": "get"}],
        "pipeline": {"audio": True, "encoder": True, "capture": True},
    })
    s.peer("session.launch.current", reply="game.preview")
    s.call("launch.current", result="game.preview")
    s.peer("session.application", STREAM)
    s.call("application", STREAM)
    s.peer("session.workload.generation", reply=4)
    s.call("workload.generation", result=4)
    # A valid process membership result cannot survive a generation change.
    for current in (4, 5):
        s.peer("session.workload.generation", reply=4)
        s.peer("session.workload.member", [23, 400], True)
        s.peer("session.workload.generation", reply=current)
        s.call("workload.owns", [4, 23, 400], current == 4)

    prepare(s, STREAM)
    s.error("invoke/player.control/1/get", b"mode", code=3)
    s.peer("session.invoke/player.control/2/get", b"mode", b"\0\xff")
    s.call("invoke/player.control/2/get", b"mode", b"\0\xff")
    move = {"PointerMove": {"dx": 4, "dy": -2}}
    adjusted = {"PointerMove": {"dx": 2, "dy": -1}}
    s.peer("session.input", move, adjusted)
    s.call("input", move, adjusted)
    vibration = [{"pad": 1, "effect": {"Rumble": {"low": 10, "high": 12}}}]
    reduced = [{"pad": 1, "effect": {"Rumble": {"low": 5, "high": 6}}}]
    s.peer("session.feedback", vibration, reduced)
    s.call("feedback", vibration, reduced)

    # An invalid observation acknowledgement is diagnosed separately from
    # media bytes. The next successful observation clears that diagnosis.
    opus = b"\xf8\xff\xfe"
    failure = {"status": 6, "failure": {"reason": "Session callback did not return a valid reply",
               "effect": "The host cannot rely on this result", "audit_id": None}}
    s.peer("session.opus/2/123", opus, b"unexpected")
    s.error("opus/2/123", opus, code=2, diagnostic=lambda raw: json.loads(raw) == failure)
    s.call("outcome", result=failure)
    for method, body in [("opus/3/124", opus), ("video/3/124/1/0", b"\0\0\1e"),
                         ("raw/3/124/1/1/1/4/4", b"\0\x80\0\xff")]:
        s.peer("session." + method, body)
        s.call(method, body)
    s.call("outcome", result=None)
    media(s)

    event(s, STREAM, "paused")
    s.error("opus/4/125", opus, diagnostic=b"prepare the stream first")
    resumed = dict(STREAM, generation=5, resuming=True)
    s.error("application", resumed, diagnostic=b"application attachment requires a fresh launch")
    prepare(s, resumed)
    event(s, STREAM, "ended")  # A late notification must leave generation 5 active.
    s.peer("session.audio/4", opus, opus)
    s.call("stream.audio", pack("<Q", 4) + opus, opus)
    event(s, resumed, "ended")
    s.peer("session.cleanup")
    s.peer("session.application.cleanup")
    s.call("cleanup")
    s.error("cleanup", diagnostic=b"session retired")
    s.run(subset=True)


def media(s):
    def packet(header, body):
        return json.dumps(header, separators=(",", ":")).encode() + b"\n" + body

    header = {"Cpu": {"width": 1, "height": 1, "format": "Rgba8", "sequence": 2,
                      "timestamp_ns": 123, "color": None, "planes": [{"offset": 0, "stride": 4}]}}
    pixels = b"\xff\0\0\xff"
    edited = b"\0\xff\0\xff"
    coded = {"Output": {"sequence": 2, "timestamp_ns": 123, "keyframe": True,
                        "after_reference_invalidation": False, "pyrowave": None}}
    # Windows accepts CPU capture, Linux requires a DMA-BUF. This session
    # has no native surface grant on either system.
    if os.name == "nt":
        s.peer("session.capture", (header, pixels), packet(header, edited))
        s.peer("session.capture.output", (header, edited), b"captured")
        s.call("stream.capture", packet(header, pixels), b"captured")
        surface = dict(storage="d3d11", resource="source", format=1, subresource=0)
    else:
        s.error("stream.capture", packet(header, pixels), diagnostic=b"Linux capture requires DMA-BUF")
        surface = dict(storage="dmabuf", fourcc=875713112, modifier=0,
                       planes=[dict(resource="source", stride=4, offset=0)])
    s.error("native", {"width": 1, "height": 1, "sequence": 2, "timestamp_ns": 123, "surface": surface},
            diagnostic=b"missing resource or wrong kind")
    s.peer("session.encoder.input", (header, pixels), packet(header, edited))
    s.peer("session.encoder.submit", (header, edited), packet(coded, b"\0\0\1e"))
    s.peer("session.encoder.output", (coded, b"\0\0\1e"), packet(coded, b"\0\0\0\1e"))
    s.call("stream.encoder", packet(header, pixels), (coded, b"\0\0\0\1e"))


def protocol(Scenario):
    service = {"id": "sample.data", "major": 1, "minor": 2, "operations": ["read", "edit"]}
    config = {"service": service, "grants": [{"owner": "trusted", "operations": ["read"]}],
              "dynamic_availability": True, "binary": True}
    s = Scenario("protocol", config)
    invocation = {"caller": "trusted", "operation": "read", "device_handle": "paired-display",
                  "body": [0, 255], "parameters": {"id": "3"}, "fields": {"theme": "dark"}}
    request = dict(invocation, interface={"id": "sample.data", "major": 1, "min_minor": 1})
    s.call("descriptor", result=service)
    # Neither a denied operation nor a mismatched interface reaches the peer.
    for denied in [dict(request, operation="edit"),
                   dict(request, interface=dict(request["interface"], min_minor=3))]:
        s.error("invoke", denied, diagnostic=b"local service call outside registration")
    s.peer("available", "read", False)
    s.error("respond", request, code=2, diagnostic=b"local service unavailable")
    s.peer("available", "read", True)
    s.call("available", request, True)
    binary = {"content": "binary", "body": [0, 128, 255], "etag": "v2", "status": "ok"}
    # An application-level refusal is a completed call with an audit receipt.
    refusal = {"result": {"Err": "Unavailable"}, "decision": {
        "disposition": {"Changed": "FailOperation"},
        "explanation": {"warning": "Read declined", "reason": "No matching entry",
                        "outcome": "No object was returned", "operation": "invoke",
                        "action": "FailOperation", "audit_id": 73},
    }}
    s.peer("available", "read", True)
    s.peer("invoke", invocation, refusal)
    s.call("invoke", request, refusal)
    for method, value in [("invoke", "ready"), ("respond", binary)]:
        s.peer("available", "read", True)
        s.peer(method, invocation, ok(value))
        s.call(method, request, ok(value))
    s.run(subset=True)


def ownership(Scenario):
    # A serialized name alone cannot authorize a native library.
    s = Scenario("session", {"library": True})
    s.error("load", {"resource": "approved", "rollback": True},
            diagnostic=b"missing resource or wrong kind")
    s.call("cleanup")
    s.run(subset=True)

    # Local activity prevents moving the same handle into stdio publication.
    # Both adapters must reject before any worker handshake reaches stdout.
    s = Scenario("session", {"worker": True, "stream_context": True})
    prepare(s, STREAM)
    s.error("publish", {"interface": "example.session", "mode": "listener"},
            diagnostic=b"incompatible worker registration")
    event(s, STREAM, "ended")
    s.run(subset=True)

    s = Scenario("protocol", {"callbacks": ["validate"]})
    request = {"caller": "builtin:moonlight", "operation": "validate", "payload": {}}
    for route in ("dispatch", "run"):
        s.peer("validate", {}, {"result": True, "decision": {"disposition": "Fulfilled"}})
        s.call(route, request, ok(True))
        if route == "dispatch":
            s.error("publish", diagnostic=b"publish requires a fresh worker")
    s.run(subset=True)


def run(Scenario):
    session(Scenario)
    protocol(Scenario)
    ownership(Scenario)
