"""Check asynchronous completions, worker publication and session resource leases."""
import json
import os
from unittest.mock import patch

from encoder_cases import (CATALOG, CODED, COMPLETE, CONFIG, FRAME, INPUT, OK, OUTPUT,
                           PENDING, PIXELS, ROUTE, completion, packet)
from session_cases import STREAM, event, ok, prepare
from worker_stdio_cases import _exchange, _text


def _registry(Scenario):
    # Receipt collection and callback delivery can race the successful submit.
    # No other call can consume a pending receipt. Retry only pending status 4.
    pending = 4, b"Request pending"
    s = Scenario("registry", {"providers": ["acme"], "ceiling_bps": 1_000_000})
    s.peer("registry.acme.encoder.enumerate", None, CATALOG)
    s.peer("registry.acme.encoder.probe", ROUTE, OK)
    s.peer("registry.acme.encoder.cleanup", None, OK)
    s.peer("registry.acme.encoder.open", ROUTE, OK)
    s.call("start", {"config": CONFIG, "selection": {"Require": "acme/software"}}, 1)
    s.call("activate", result=2)

    s.peer("registry.acme.encoder.control", "RequestKeyframe", completion("Applied"))
    s.call("request_control", "RequestKeyframe", None)
    s.error("request_output", code=4, diagnostic=b"Collect outstanding reply first")
    s.call("finish", retry=pending, result=completion("Applied"))
    s.error("finish", diagnostic=b"No pending request")

    s.peer("registry.acme.encoder.control", {"SetBitrate": 1_000_000}, completion("Applied"))
    s.call("request_bitrate", 1_500_000, None)
    notice = dict(warning="Encoder bitrate was capped",
                  reason="The requested rate exceeds the saved host bitrate ceiling",
                  outcome="The encoder applies the saved bitrate ceiling.",
                  operation="encoder.control", action="Degrade", audit_id=None)
    decision = dict(disposition={"Changed": "Degrade"}, explanation=notice)
    s.call("finish", retry=pending, result=dict(result={"Ok": 1_000_000}, decision=decision))

    coded = packet(OUTPUT, CODED)
    s.peer("registry.acme.encoder.submit", (FRAME, PIXELS), completion(True))
    s.peer("registry.acme.encoder.poll", None, coded)
    s.peer("registry.acme.encoder.poll", None, PENDING)
    s.call("request_encode", INPUT, None)
    s.call("finish", retry=pending, result=len(coded).to_bytes(8, "little") + coded)
    s.peer("registry.acme.encoder.poll", None, PENDING)
    s.call("request_output", result=None)
    s.call("finish", retry=pending)
    s.peer("registry.acme.encoder.drain", None, COMPLETE)
    s.call("request_drain", result=None)
    s.call("finish", retry=pending, result=COMPLETE)
    s.peer("registry.acme.encoder.cleanup", None, OK)
    s.run(subset=True, unordered=True)


def _helper(Scenario):
    # The helper may finish before the caller sees the successful enqueue.
    s = Scenario("diagnostics")
    s.call("lifecycle.helper", {"name": "jobs", "capacity": 1}, None)
    data = b"frame\x00\xff"
    s.peer("diagnostics.work.jobs", data)
    s.call("lifecycle.send.jobs", data, None)
    s.call("lifecycle.finish", result="finished")
    s.run(subset=True, unordered=True)


def _worker(s, descriptor, operation, payload, result, scoped):
    request = dict(caller="builtin:moonlight", operation=operation, payload=_text(payload))
    version = 4 if scoped else 3
    if scoped:
        request = dict(id=list(range(16)), request=request)
    hello = dict(protocol=f"streaming.interfaces.v{version}", descriptor=descriptor)
    with patch.dict(os.environ, STREAMING_SCOPED_CALLS=str(int(scoped))):
        os.environ.pop("STREAMING_WORKER_COMPLETION", None)
        _exchange(s, [request], [hello, ok(_text(result))])


def _publication(Scenario):
    for scoped in (False, True):
        plan = dict(prefer_encoder=None, rumble_percent=None, haptics_percent=None,
                    stick_deadzone=None, invert_left_y=True, invert_right_y=None)
        matrix = [[1000, 0, 0, 0], [0, 1000, 0, 0], [0, 0, 1000, 0]]
        for mode, operation, callback, result in (
            ("listener", "prepare", "session.prepare", plan),
            ("frame", "plan", "session.frame_plan", matrix),
            ("processing", "input_plan", "session.input_plan", {"pointer_percent": 66}),
        ):
            s = Scenario("session", {"worker": True})
            operations = [operation, "event"] if mode == "listener" else [operation]
            descriptor = dict(id="example.session", major=1, minor=0, operations=operations)
            registration = dict(interface=descriptor["id"], mode=mode)
            if mode == "processing":
                registration["operations"] = operations
            s.peer(callback, STREAM, ok(result))
            s.call("publish", registration)
            _worker(s, descriptor, operation, STREAM, result, scoped)

        s = Scenario("protocol", {"callbacks": ["validate"]})
        operations = "describe validate interpret event segment action discovery page menu plan stream artwork"
        descriptor = dict(id="streaming.client-protocol", major=2, minor=0,
                          operations=operations.split())
        s.peer("validate", {}, {"result": True, "decision": {"disposition": "Fulfilled"}})
        s.call("publish", result=None)
        _worker(s, descriptor, "validate", {}, True, scoped)


def _protocol_hook(Scenario):
    # A standalone protocol listener must refuse a caller before entering
    # the callback. The correct caller can still use the same endpoint.
    listener = dict(interface="sample.check", stages=["before_auth"])
    s = Scenario("protocol", {"listener": listener})
    operation = "client.before_auth.v1"
    s.call("descriptor", result=dict(id=listener["interface"], major=1, minor=0,
                                     operations=[operation]))
    body = dict(request_id=17, stage="before_auth", operation="server.discover",
                encrypted=False, connected=False)
    request = dict(operation=operation, payload=body)
    refusal = dict(warning="Client callback refused",
                   reason="The caller is not the host's paired protocol adapter",
                   outcome="This caller receives no client response",
                   operation=operation, action="FailOperation", audit_id=None)
    s.call("dispatch", dict(request, caller="other"), dict(
        result={"Err": "ProviderFailed"},
        decision=dict(disposition={"Changed": "FailOperation"}, explanation=refusal)))
    advice = {"require": ["encrypted"]}
    s.peer("event", dict(body, device=None, app_id=None, outcome=None),
           dict(result=advice, decision={"disposition": "Fulfilled"}))
    s.call("dispatch", dict(request, caller="builtin:moonlight"), ok(advice))
    s.run(subset=True)


def _protocol_callbacks(Scenario):
    # Every callback goes through both the in-process operation and worker
    # router. Use non-default results so falling back silently cannot pass.
    entry = dict(id=4, uuid="demo", name="Example")
    device = dict(prefer_virtual=False, display_mode="")
    profile = dict(path="/stream", fields={}, signal="ordinary", paired=True, remembered=False,
                   device_handle="demo", attributes={}, device=device, settings={})
    request = dict(operation="sample", fields={}, parameters={}, device_handle="demo",
                   attributes={}, settings={}, connected=True, control=False, channels=[],
                   negotiated={}, shortcuts=[], body=[0, 255], size=2, numbers={}, connection=None,
                   tuning=None, catalog=None)
    facts = dict(current=entry, live=None, available=[], attributes={}, paired=True,
                 virtual_ready=True, shortcuts=[], context={})
    page = dict(entries=[entry], offset=0, total=1, current=4, hdr=False, restricted=False,
                context={})
    menu = dict(hidden=[], input=True, monitor=True, custom_monitor=False, game=True, owner=True,
                launch=True, view=True, terminate=False, running=entry)
    preferences = dict(gamepad="auto", scale_factor=None, virtual_display=False,
                       use_app_identity=False, per_client_app_identity=False)
    mode = dict(width=640, height=480, refresh_millihz=60000)
    launch = dict(app=entry, tile=None, preferences=preferences, attributes={}, device=device,
                  requested=mode, virtual_display=None, hdr=False, local_audio=True, active=True,
                  fields={}, context={})
    update = dict(event=dict(stream=STREAM, phase="preparing"), connection="test",
                  channels=[], negotiated={}, context={})
    stage = dict(request_id=9, stage="before_launch", operation="sample", encrypted=False,
                 connected=False, device=None, app_id=None, outcome=None)
    catalog = dict(desktop=None, tiles=[], include_presets=False, saved_order=False)
    selection = dict(missing_id=None, display=None, default_display=None,
                     resume_matching=False, allow_viewers=False, resize_stream=False)
    interpreted = dict(active=True, remember=False, catalog=catalog, selection=selection,
                       direct_pointers=False, suppress_rumble=False, context={})
    plan = dict(display=None, virtual_refresh_millihz=None, virtual_display=None,
                isolate=False, identity="device", unnamed_device=None, scale_percent=85,
                gamepad="inherit", actions=False, variables=[], rates=[], channels=[],
                video=dict(ceiling_kbps=None, repair_percent=None), observe_stream=True)
    stream = dict(prefer_encoder=None, rumble_percent=75, haptics_percent=None,
                  stick_deadzone=None, invert_left_y=None, invert_right_y=None)
    callbacks = {
        "validate": ({}, False),
        "event": (stage, {"require": ["encrypted"]}),
        "interpret": (profile, interpreted),
        "action": (request, {"reply": "ready"}),
        "discovery": (facts, {"game": 4, "state": "test", "fields": [["rate", "60"]]}),
        "page": (page, [dict(id=4, title="Updated", hdr=True, fields=[])]),
        "menu": (menu, {"entries": [entry], "leading": 1}),
        "plan": (launch, plan),
        "stream": (update, stream),
    }
    s = Scenario("protocol", {"callbacks": list(callbacks), "artwork": {"7": [1, 0, 255]},
                              "manifest": {"query": ["theme"]}})

    def request_for(operation, payload):
        return dict(caller="builtin:moonlight", operation=operation, payload=payload)

    def description(raw):
        result = json.loads(raw)
        manifest = result["result"]["Ok"]
        return manifest["query"] == ["theme"] and result == ok(manifest)

    for method in ("run", "dispatch"):
        s.call(method, request_for("describe", None), description)
        s.call(method, request_for("artwork", {"id": 7, "offset": 1}), ok([0, 255]))
        for operation, (payload, reply) in callbacks.items():
            body = dict(payload, datagrams=[]) if operation == "action" else payload
            s.peer(operation, body, dict(result=reply, decision={"disposition": "Fulfilled"}))
            s.call(method, request_for(operation, payload), ok(reply))
    s.run(subset=True)


def _owner(Scenario):
    # Force the portable listener to marshal calls to its dedicated owner.
    s = Scenario("session", dict(owner_thread=True, cleanup=True, stream_context=True))
    prepare(s, STREAM)
    event(s, STREAM, "connected")
    event(s, STREAM, "ended")
    s.peer("session.cleanup")
    s.call("cleanup")
    s.run(subset=True)


def _listener(Scenario, *, resources=True):
    # Use the same trusted C library as the portable fixture. Check a real
    # listener action before and after the connected event.
    grant = dict(interface="example.session", major=1, operation="phase")
    s = Scenario("session", dict(library=True, invoke=[grant]), peer=False)
    s.call("load", dict(resource="approved", rollback=True))
    plan = dict(prefer_encoder=None, rumble_percent=50, haptics_percent=None,
                stick_deadzone=4096, invert_left_y=None, invert_right_y=True)
    s.call("prepare", STREAM, ok(plan))
    s.call("invoke/example.session/1/phase", result=b"\0")
    s.call("event", dict(stream=STREAM, phase="connected"), ok(None))
    s.call("invoke/example.session/1/phase", result=b"\3")
    s.call("cleanup")
    s.run(subset=True, resources=resources)


def _lease(Scenario):
    # Neither caller nor peer imports a GPU object. Use inert descriptors
    # to check duplication, metadata and synchronous delivery.
    s = Scenario("session", dict(stream_context=True, observe=["raw"],
                                 pipeline={"capture": True}))
    prepare(s, STREAM)
    frame = dict(sequence=2, timestamp_ns=123, width=2, height=2)
    image = dict(fourcc=875713112, modifier=0)
    plane = dict(resource="plane", stride=8, offset=0, acquire_fence="ready")
    surface = dict(image, storage="dmabuf", planes=[plane])
    view = dict(view="plane0", stride=8, offset=0, size=0, acquire_fence="fence0")
    media = dict(frame, kind="raw", storage="dmabuf", format=image["fourcc"],
                 modifier=0, planes=[view])
    s.peer("session.native", dict(stream=STREAM, media=media))
    s.call("native", dict(frame, surface=surface), None)

    with open(os.devnull, "rb") as source:
        original = source.fileno()
        capture = dict(frame, **image, color="Srgb",
                       planes=[dict(fd=original, pitch=8, offset=0, acquire_fence=None)])

        def borrowed(data):
            header, separator, tail = data.partition(b"\n")
            item = json.loads(header)
            fd = item["DmaBuf"]["planes"][0]["fd"]
            item["DmaBuf"]["planes"][0]["fd"] = original
            return (type(fd) is int and fd >= 0 and fd != original and
                    item == {"DmaBuf": capture} and separator and not tail)

        s.peer("session.capture", borrowed)
        s.peer("session.capture.output", borrowed, b"delivered\0")
        s.call("stream.capture", packet({"DmaBuf": capture}), b"delivered\0")
        event(s, STREAM, "ended")
        s.call("cleanup")
        s.run(subset=True, resources=True, pass_fds=(original,))


def run(Scenario):
    _publication(Scenario)
    _protocol_hook(Scenario)
    _protocol_callbacks(Scenario)
    _owner(Scenario)
    _listener(Scenario)
    _lease(Scenario)
    _registry(Scenario)
    _helper(Scenario)
