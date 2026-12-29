"""Linux sandbox qualification using an encoder-only grant and synthetic CPU frames."""
import json
import os
from pathlib import Path

from encoder_cases import (CATALOG, CODED, COMPLETE, FRAME, INPUT, OK, OUTPUT, PENDING,
                           PIXELS, ROUTE, completion, packet)


ENCODER = dict(interface="streaming.worker", major=1, operation="encoder")
DESCRIPTOR = dict(id="streaming.encoder", major=1, minor=6, client_crate="streaming-host-sdk",
                  operations="enumerate probe open submit poll control drain handoff".split())
REGION = dict(x=1, y=2, width=8, height=6, qp_delta=-4)
HINTED = packet(dict(frame=FRAME, regions=[REGION]), PIXELS)
# The synthetic encoder marks only the unit whose hint arrived intact.
MARKED = CODED[:-1] + b"\x04"


def run(Scenario):
    if os.environ.get("STREAMING_WORKER_SCENARIO") != "1":
        return
    image = Path("worker-encoder").read_bytes()
    config = dict(policy=dict(rules=[dict(operation=ENCODER, access="ordinary")]),
                  resources=dict(encoder_channel=dict(timeout_ms=5000)))
    scope = None

    def review(raw):
        nonlocal scope
        resources = json.loads(raw)
        scope = resources["scope"]
        selected = json.loads(scope)["sandbox"]
        return (resources["operations"] == [ENCODER] and resources["paths"] is None
                and selected["native"] is False
                and selected["resources"]["encoder_channel"] == config["resources"]["encoder_channel"])

    s = Scenario("sandbox", config)
    s.call("resources", result=review)
    s.run(subset=True)

    identity = dict(owner="example.encoder", scope=scope, revision=1)
    status = dict(identity, active=True, confirmed=False, level="user",
                  snapshot=dict(level="user", revision=1, operations=[ENCODER]))
    for close in ("encoder.shutdown", "encoder.cleanup"):
        s = Scenario("sandbox", config)
        s.call("activate", dict(identity, request=dict(required=[ENCODER]), approved=[ENCODER]), True)
        s.peer("sandbox.image", status, image)
        s.call("spawn", result=True)
        s.call("activation", result=dict(status, confirmed=True))
        s.call("encoder.descriptor", result=DESCRIPTOR)
        # No raw stdin or processor exchange on a dedicated encoder channel.
        s.error("write", b"raw", diagnostic=b"worker not started")
        s.error("processor.process", {}, code=3, diagnostic=b"unsupported operation")
        s.call("encoder.enumerate", result=CATALOG)
        s.call("encoder.probe", ROUTE, OK)
        s.call("encoder.handoff", result=OK)
        s.call("encoder.open", ROUTE, OK)
        s.call("encoder.control", "RequestKeyframe", completion("Applied"))
        s.error("encoder.submit", packet(dict(frame=FRAME, regions=[REGION] * 17), PIXELS),
                diagnostic=b"At most 16 encoder regions are allowed")
        invalid = dict(REGION, width=16)
        s.error("encoder.submit", packet(dict(frame=FRAME, regions=[invalid]), PIXELS),
                diagnostic=b"Invalid encoder region shape or quantizer delta")
        s.call("encoder.submit", HINTED if close == "encoder.shutdown" else INPUT, completion(True))
        if close == "encoder.shutdown":
            s.call("encoder.submit", INPUT, completion(False))
            s.call("encoder.poll", result=PENDING)
            s.call("encoder.output_due", result={"Ok": True})
            s.call("encoder.poll", result=(OUTPUT, MARKED))
            s.call("encoder.poll", result=PENDING)
            s.call("encoder.output_due", result={"Ok": False})
        else:
            s.call("encoder.drain", result=(OUTPUT, CODED))
        s.call("encoder.drain", result=COMPLETE)
        s.call(close, result=None)
        s.call("active", result=False)
        s.error("encoder.poll", code=2, diagnostic=b"media worker approval withdrawn")
        s.call("retire", result=None)
        s.call("status", result=dict(status, active=False, confirmed=True))
        s.run(subset=True)
