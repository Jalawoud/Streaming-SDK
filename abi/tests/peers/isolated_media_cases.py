"""Linux sandbox qualification using an encoder-only grant and synthetic CPU frames."""
import json
import os
from pathlib import Path

from encoder_cases import CATALOG, CODED, COMPLETE, INPUT, OK, OUTPUT, PENDING, ROUTE, completion


ENCODER = dict(interface="streaming.worker", major=1, operation="encoder")
DESCRIPTOR = dict(id="streaming.encoder", major=1, minor=5, client_crate="streaming-host-sdk",
                  operations="enumerate probe open submit poll control drain handoff".split())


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
        s.call("encoder.submit", INPUT, completion(True))
        if close == "encoder.shutdown":
            s.call("encoder.submit", INPUT, completion(False))
            s.call("encoder.poll", result=PENDING)
            s.call("encoder.output_due", result={"Ok": True})
            s.call("encoder.poll", result=(OUTPUT, CODED))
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
