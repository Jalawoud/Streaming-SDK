"""Exercise provider acquisition, callbacks and coded delivery without hardware."""
import json


def packet(header, payload=b""):
    return json.dumps(header, separators=(",", ":")).encode() + b"\n" + payload


def completion(value):
    return {"result": {"Ok": value}, "decision": {"disposition": "Fulfilled"}}


CONFIG = {
    "width": 16, "height": 16, "frame_rate": {"numerator": 60, "denominator": 1},
    "bitrate_bps": 2_000_000, "codec": "H264", "bit_depth": "Eight", "chroma": "Yuv420",
    "color": {"space": "Bt709", "range": "Limited", "hdr": None}, "slices_per_frame": 1,
    "max_reference_frames": 0, "intra_refresh": False, "low_latency": True, "adapter": None,
    "input": {"Cpu": "Rgba8"}, "pyrowave": None, "tuning": {},
}
ROUTE = {"candidate": "software", "config": CONFIG}
CATALOG = {"Ok": [{"id": "software", "name": "Test", "hardware": False,
                   "codecs": ["H264"], "inputs": [{"Cpu": "Rgba8"}]}]}
OK = {"Ok": None}
TIMING = {"sequence": 71, "timestamp_ns": 1000}
FRAME = {"Cpu": {"width": 16, "height": 16, "format": "Rgba8", **TIMING, "color": None,
                 "planes": [{"offset": 0, "stride": 64}]}}
PIXELS = bytes(range(256)) * 4
INPUT = packet(FRAME, PIXELS)
OUTPUT = {"Output": {**TIMING, "keyframe": True, "after_reference_invalidation": False,
                     "pyrowave": None}}
CODED = b"\x00\x00\x00\x01\x65\xff\n\x00"
PENDING = packet("Pending")
COMPLETE = packet("Complete")


def encoder(Scenario):
    reuse = {"AfterRelease": "test-encoder"}
    s = Scenario("encoder", {"provider": "callback", "reuse": reuse, "diagnostics": True})
    s.peer("encoder.enumerate", None, CATALOG)
    s.call("enumerate", result=CATALOG)
    s.call("resource_reuse", ROUTE, reuse)
    s.peer("encoder.probe", ROUTE, OK)
    s.peer("encoder.cleanup", None, OK)
    s.call("probe", ROUTE, OK)

    notice = {"operation": "encoder.open", "warning": "Encoder unavailable",
              "outcome": "Retry the operation."}
    error = {"kind": "Unavailable", "reason": "Device busy", "requirement": None, "audit_id": 27}
    s.peer("encoder.open", ROUTE, {"Err": error})
    s.peer("encoder.cleanup", None, OK)
    s.call("open", ROUTE, {"Err": error})
    s.error("submit", INPUT, diagnostic=b"Open an encoder first")
    s.error("warn", {**notice, "warning": "Bad\nwarning", "error": error},
            diagnostic=b"The explanation has an invalid cause, effect or action")
    warning = {**notice, "action": "FailOperation", "reason": "Device busy", "audit_id": 27}
    s.peer("encoder.diagnostic", warning)
    s.call("warn", {**notice, "error": error}, warning)

    s.peer("encoder.open", ROUTE, OK)
    s.call("open", ROUTE, OK)
    s.error("open", ROUTE, diagnostic=b"Clean up the encoder first")
    s.peer("encoder.control", "RequestKeyframe", completion("Applied"))
    s.call("control", "RequestKeyframe", completion("Applied"))
    for accepted in (False, True):
        s.peer("encoder.submit", (FRAME, PIXELS), completion(accepted))
        s.call("submit", INPUT, completion(accepted))
    s.error("submit", INPUT, diagnostic=b"Duplicate in-flight sequence")
    s.peer("encoder.output_due", None, {"Ok": False})
    s.call("output_due", result={"Ok": False})
    s.peer("encoder.poll", None, PENDING)
    s.call("poll", result=PENDING)
    s.peer("encoder.output_due", None, {"Ok": True})
    s.call("readiness", result=True)
    s.peer("encoder.drain", None, packet(OUTPUT, CODED))
    s.call("drain", result=(OUTPUT, CODED))
    s.error("submit", INPUT, diagnostic=b"Encoder intake is closed")
    s.peer("encoder.drain", None, COMPLETE)
    s.call("drain", result=COMPLETE)
    s.peer("encoder.cleanup", None, OK)
    s.call("cleanup", result=None)
    s.call("cleanup", result=None)
    s.run(subset=True)


def registry(Scenario):
    s = Scenario("registry", {"providers": ["acme"], "hook_factory": True})
    request = {"config": CONFIG, "selection": {"Require": "acme/software"}}
    s.error("finish", diagnostic=b"No pending request")
    for method in ("qualifies_offer", "start"):
        s.peer("registry.acme.encoder.enumerate", None, CATALOG)
        s.peer("registry.acme.encoder.probe", ROUTE, OK)
        s.peer("registry.acme.encoder.cleanup", None, OK)
        if method == "qualifies_offer":
            s.call(method, request, True)
    s.peer("registry.acme.encoder.open", ROUTE, OK)
    s.peer("registry.hooks.open", CONFIG, ["filter"])
    s.call("start", request, 1)
    s.call("failure", result=None)
    s.call("selected", result="acme/software")
    s.call("activate", result=2)
    s.call("ensure_available", result="SameInstance")
    for method, result in (("control", completion("Applied")), ("control_status", "Applied")):
        s.peer("registry.acme.encoder.control", "RequestKeyframe", completion("Applied"))
        s.call(method, "RequestKeyframe", result)
    filtered = PIXELS[::-1]
    s.peer("registry.hook.filter.before", (FRAME, PIXELS), b"\x01" + packet(FRAME, filtered))
    s.peer("registry.acme.encoder.submit", (FRAME, filtered), completion(True))
    unit = packet(OUTPUT, CODED)
    s.peer("registry.acme.encoder.poll", None, unit)
    s.peer("registry.acme.encoder.poll", None, PENDING)
    batch = len(unit).to_bytes(8, "little") + unit
    s.peer("registry.hook.filter.after", b"\x00" + batch)
    s.call("encode", INPUT, batch)
    s.peer("registry.acme.encoder.poll", None, PENDING)
    s.call("poll")
    s.peer("registry.acme.encoder.drain", None, COMPLETE)
    s.call("drain", result=COMPLETE)
    reason = "ENCODER_NO_VIABLE_BACKEND"
    audit = []
    for complete, audit_id, decision in [(False, 1, "NeedsEvidence"), (True, 2, "Terminate")]:
        proof = {"condition": {"reason": reason},
                 "evidence": {"fallbacks": {"complete": complete, "candidates": []}}}
        s.call("assess_target", proof, {"audit_id": audit_id, "decision": decision})
        action = {"audit_id": audit_id, "phase": "Session", "reason": reason, "target": 2}
        s.call("enforcement", result=action if complete else None)
        audit.append({**action, "decision": decision, "policy": 7})
    s.call("audit", result=audit)
    # A terminal host decision blocks even deferred work before any callback.
    for method, data in [("request_encode", INPUT), ("request_output", b""),
                         ("request_control", "RequestKeyframe"), ("request_bitrate", 1_000_000),
                         ("request_drain", b"")]:
        s.error(method, data, code=2, diagnostic=b"Host closed the target. Read enforcement.")
    s.peer("registry.acme.encoder.cleanup", None, OK)
    s.peer("registry.hooks.close", b"", None)
    s.run(subset=True)


def run(Scenario):
    encoder(Scenario)
    registry(Scenario)
