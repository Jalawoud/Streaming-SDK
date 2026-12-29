"""Callback recovery, reporting and negotiated state across language bindings."""
import json
from pathlib import Path


def bridge(Scenario):
    s = Scenario("bridge")
    payload = b"\0\xff\xfe\t\0"
    s.peer("borrow", payload, payload[::-1])
    s.call("borrow", payload, payload[::-1])
    s.error("runtime.retire", b"premature", 1, b"expected empty input")
    s.call("runtime.retire")
    s.call("runtime.retire")
    s.run(subset=True)

    absent = Scenario("bridge", peer=False)
    absent.error("invoke", payload, 3, b"unsupported operation")
    absent.call("echo", payload, payload)
    absent.run(subset=True)


def cooperative(Scenario):
    """Check callback order, independent validation, key scoping and withdrawal."""
    s = Scenario("cooperative", dict(participants=[
        dict(name="cap"), dict(name="edit", key="rate", priority=5),
    ]))
    request = dict(key="rate", value=30)

    def offer(name, request, candidate, approved=True):
        s.peer("cooperative.call." + name, request, candidate)
        s.peer("cooperative.accept." + name, dict(request, candidate=candidate), bytes([approved]))

    offer("edit", request, 25)
    offer("cap", request, 80, False)
    s.call("collect", request, [dict(name="edit", value=25)])
    offer("edit", request, 25)
    offer("cap", dict(request, value=25), 20)
    s.call("transform", request, 20)
    offer("cap", dict(key="other", value=30), 10)
    s.call("first", dict(key="other", value=30), [10])
    limits = dict(key="rate", value=dict(min=10, max=80))
    offer("edit", limits, dict(min=12, max=40, preferred=30))
    offer("cap", limits, dict(min=10, max=20))
    s.call("constrain", limits, dict(min=12, max=20, value=20))
    s.call("revoke", "edit", None)
    s.peer("cooperative.call.cap", request, b"")
    s.call("transform", request, 30)
    s.error("revoke", "missing")
    s.run()


def reporting(Scenario):
    s = Scenario("reporting")
    expected = dict(reason="HDR_UNAVAILABLE", classification="warning", summary="HDR is unavailable")

    def registered(data):
        entries = json.loads(data)
        return expected in entries and len({r["reason"] for r in entries}) == len(entries)

    s.call("reason.all", result=registered)
    # A peer can report registered evidence but must not choose host policy.
    report = dict(reason=expected["reason"], error="display offline")
    s.error("report", dict(report, decision="Terminate"))
    s.peer("reporting.condition", dict(expected, error=report["error"]))
    s.call("report", report, None)
    s.run(subset=True)


def negotiate(Scenario):
    channel = dict(offer="x-test", value=1, flags=64,
                   messages=[dict(id=21776, max=72, send=True, reliable=False)])
    options = dict(extensions=dict(transport=dict(poll_us=125, channels=[channel])))
    s = Scenario("negotiation", dict(declaration=options))
    offer = {"sdp": "a=x-test:1"}
    s.call("negotiate", offer, lambda b: json.loads(b)["messages"][0]["key"] == 21776)
    s.call("message.belongs", [21776, 1], True)
    s.call("message.accepts", [21776, 72], True)
    s.call("message.accepts", [21776, 73], False)
    s.error("negotiate", {})
    s.error("message.accepts", [21776, 72], 1, b"unknown negotiated message")
    s.call("negotiate", dict(offer, reserved=[21776]), lambda b: json.loads(b)["messages"] == [])
    s.run(subset=True)


def portable(Scenario):
    stream = dict(session_id=1, generation=4, resuming=False, app_id=3,
                  width=640, height=480, fps=60, bitrate_bps=1000000, codec="H264",
                  bit_depth="Eight", chroma="Yuv420", hdr_requested=False, audio=True,
                  audio_duration_ms=5, controller=True, haptics_pcm=False)
    Path("portable-service").write_bytes(b"")
    s = Scenario("portable", {"observe": ["opus"]})
    for name in ("attach_table", "create"):
        s.error(name, "unbound")
    flags = dict(prepare=True, event=True, invoke=True, observe=True)
    done = {"action": "fulfilled", "value": None}
    s.call("attach", result={"result": dict(done, value=flags), "rollback": None})
    s.call("capabilities", result=flags)
    request = dict(stream=stream, services=False)
    plan = dict(rumble_percent=0, invert_right_y=False)
    s.peer("portable.prepare", request, dict(done, value=plan))
    s.call("prepare", request, dict(done, value=dict(
        plan, prefer_encoder=None, haptics_percent=None, stick_deadzone=None, invert_left_y=None)))
    media = dict(kind="opus", timestamp_ns=777, sequence=2**64 - 1)
    s.peer("portable.observe", dict(stream=stream, media=dict(media, view="plane0", size=3)), done)
    s.call("observe", json.dumps(dict(stream=stream, media=media)).encode() + b"\n\xf8\xff\xfe", done)
    s.peer("portable.close", reply=done)
    s.call("close", result=done)
    s.run(subset=True)

    # Reenter the host while prepare owns an explicit service. Check opaque
    # request and reply bytes at both ends, including the embedded zero.
    grant = dict(interface="settings", major=1, operation="get")
    query = dict(grant, capacity=1)
    Path("portable-service").write_bytes(json.dumps(query).encode() + b"\n\x00")
    s = Scenario("portable", dict(services=[grant]))
    s.call("attach", result={"result": dict(done, value=dict(flags, observe=False)), "rollback": None})
    request = dict(stream=stream, services=True)
    answer = dict(done, value=1)
    plan = dict(rumble_percent=42)
    s.peer("portable.prepare", request, dict(done, value=plan))
    s.peer("portable.service", (query, b"\0"), json.dumps(answer).encode() + b"\n\x2a")
    s.expected.append(("portable.invoke", (answer, b"\x2a")))
    s.call("prepare", request, dict(done, value=dict(
        plan, prefer_encoder=None, haptics_percent=None, stick_deadzone=None,
        invert_left_y=None, invert_right_y=None)))
    event = dict(request, phase=3)
    s.peer("portable.event", event, done)
    s.call("event", event, done)
    s.peer("portable.close", reply=done)
    s.call("close", result=done)
    s.run(subset=True)


def codecs(Scenario):
    def manifest(data):
        module = json.loads(data)
        return (module["id"] == "host.video.encoder" and module["contract"] == "ffmpeg-encoder/1"
                and module["limit"] > 0 and module["validate"] == "library"
                and "linux" in module["target"])

    def installed(data):
        # Check discovery only. Never load a machine's optional driver.
        result = json.loads(data)
        return (set(result) in ({"Ok"}, {"Err"}) and
                isinstance(next(iter(result.values())), str) and any(result.values()))

    s = Scenario("codecs", peer=False)
    s.call("update_module", result=manifest)
    s.call("pyrowave.installed_library", result=installed)
    s.run(subset=True)


def run(Scenario):
    for scenario in (bridge, cooperative, reporting, negotiate, portable, codecs):
        scenario(Scenario)
