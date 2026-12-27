"""Scope retirement, audit correlation, and private host log storage."""
import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch


OWNER = "fixture.capture"
WARNING = dict(operation="capture.open", action="UseFallback", audit_id=2**61 + 7,
               warning="Camera unavailable", reason="Device busy", outcome="Using test pattern")


def _scope(Scenario):
    s = Scenario("diagnostics", {"owner": OWNER})
    s.call("lifecycle.claim", ["camera", {"after_release": "fixture.camera"}], None)
    s.call("lifecycle.confirm_release", "camera", None)
    s.error("lifecycle.confirm_release", "camera", diagnostic=b"missing claim")
    s.call("lifecycle.reserve", {"after_release": "fixture.camera"}, None)
    for name in ("device", "buffers"):
        s.call("lifecycle.defer", name, None)
    s.call("lifecycle.started", result="running")
    message = dict(level="Info", message="Provider online")
    s.peer("diagnostics.record", message)
    s.call("lifecycle.log", message, None)
    s.call("lifecycle.helper", dict(name="jobs", capacity=1), None)
    s.call("lifecycle.cancel", result="retiring")
    # No job is started. The stopped mailbox must reject a new submission.
    s.error("lifecycle.send.jobs", b"frame\0", code=2)
    s.call("lifecycle.started", result="retiring")
    s.call("lifecycle.cancelled", result=True)
    failure = dict(reason="Output busy", audit_id=WARNING["audit_id"])
    s.peer("diagnostics.record", dict(
        failure, operation="provider.cleanup", action="Degrade", warning="Provider cleanup failed",
        outcome="The host continues teardown and may start another provider."))
    s.call("lifecycle.warn", failure, failure)
    for step in ("drain", "buffers", "device"):
        s.peer("diagnostics.cleanup", step, None)
    s.call("lifecycle.finish_with", "drain", "finished")
    s.call("lifecycle.finish", result="finished")
    s.error("lifecycle.log", message, 2, b"provider has finished")
    s.run(subset=True)


def _outcomes(Scenario):
    s = Scenario("diagnostics")
    s.call("lifecycle.defer", "shutdown", None)
    s.error("log", dict(level="Warn", message="invalid\nmessage"),
            diagnostic=b"expected a bounded, single-line log message")
    s.peer("diagnostics.record", dict(level="Warn", message="Retrying"))
    s.call("log.message", ["Warn", "Retrying"], None)
    feature = dict(warning="Slow input", reason="Queue full", outcome="Retrying",
                   operation="feature.warning", action="Degrade", audit_id=None)
    s.peer("diagnostics.record", feature)
    s.call("log.warning", ["Slow input", "Queue full", "Retrying"], None)
    failure = dict(operation="capture.open", action="FailOperation",
                   reason="Device busy", audit_id=WARNING["audit_id"])
    s.peer("diagnostics.record", failure)
    s.call("log", failure, None)
    s.peer("diagnostics.record", failure)
    s.call("log.forward", b"noise\n" + json.dumps(failure).encode() + b"\npartial", None)
    decision = dict(disposition={"Changed": "UseFallback"}, explanation=WARNING)
    s.peer("diagnostics.record", WARNING)
    s.call("outcome.explain", WARNING, decision)
    s.call("outcome.forward", dict(wrapper={}, downstream=decision, same_result=True),
           dict(inherited=True, decision=decision))
    cause = "The changed outcome has no reason or effect"
    violation = dict(warning="Plugin operation outcome violated its contract",
                     action="Degrade", operation="outcome.check", reason=cause,
                     outcome="The result is unconfirmed.", audit_id=None)
    s.peer("diagnostics.record", violation)
    s.error("outcome.check", dict(decision={"disposition": decision["disposition"]}),
            diagnostic=cause.encode())
    s.peer("diagnostics.record", dict(violation, operation="capture.open"))
    s.call("outcome.report_violation", ["capture.open", cause, violation["outcome"]], None)
    s.call("outcome.check", dict(decision=decision, success=True), decision)
    s.peer("diagnostics.cleanup", "shutdown", None)  # implicit close owns the last release
    s.run(subset=True)


def _metadata(Scenario):
    # Metadata alone must never grant an operation. Do not inherit launcher
    # declarations from a developer's environment when probing startup.
    approval = dict(level="root", owner=f"publisher:{'1' * 64}:camera",
                    artifact="2" * 64, revision=9, operations=[])
    operation = dict(interface="vibeshine.worker", major=1, operation="state")
    s = Scenario("diagnostics")
    s.call("privileges.worker_startup", result=None)
    s.call("privileges.native_startup", result=None)
    s.error("privileges.native", dict(approval, revision=0))
    s.call("privileges.native", approval, approval)
    s.call("privileges.native_allows", [approval, operation], False)
    with patch.dict(os.environ):
        os.environ.pop("VIBESHINE_EFFECTIVE_GRANTS", None)
        os.environ.pop("VIBESHINE_NATIVE_APPROVAL", None)
        s.run(subset=True)


def _trace(Scenario):
    def timeline(data):
        batch = json.loads(data)
        worker, queued, started, enter, leave, done = batch["events"]
        return (batch["dropped"] == 0 and worker["kind"] == "worker_stage"
                and worker["name"] == "frame.ready" and worker["instance"] == queued["instance"]
                and worker["plugin"] == queued["plugin"] == OWNER
                and queued["kind"] == "queued" and queued["operation"] == "capture.poll"
                and queued["budget_ns"] == 9000 and started["kind"] == "started"
                and enter["kind"] == leave["kind"] == "stage"
                and [enter["name"], leave["name"]] == ["callback.enter", "callback.exit"]
                and done["kind"] == "finished" and done["outcome"] == "completed"
                and all(event["id"] == queued["id"] for event in (started, enter, leave, done)))

    s = Scenario("diagnostics", dict(owner=OWNER, recorder_capacity=32))
    s.call("trace.enabled", result=True)
    s.call("trace.mark", "before.poll", None)
    s.call("trace.stage", "frame.ready", None)
    action = dict(operation="capture.poll", budget_ns=9000)
    payload = b"\x00\xff\x01"
    s.peer("diagnostics.action", action, payload)
    s.call("trace.action", action, payload)
    s.call("trace.read", result=timeline)
    s.call("trace.read", result=dict(events=[], dropped=0))
    s.run(subset=True)


def _activities(Scenario):
    s = Scenario("diagnostics", dict(owner=OWNER, recorder_capacity=64))
    s.call("log.owner", result=OWNER)
    frame = dict(operation="video.presentation", track="video", budget_ns=8_000_000)
    s.error("trace.queue", dict(frame, plugin="other"))
    s.error("trace.queue_at", frame, diagnostic=b"age_ns is required only for trace.queue_at")
    s.call("trace.queue_at", dict(frame, age_ns=1_000_000), 1)
    s.peer("diagnostics.enter", 1, b"\0\xff")
    s.call("activity.enter", 1, b"\0\xff")
    s.error("activity.mark", [1, "bad stage"])
    s.call("activity.mark", [1, "encoder.submitted"], None)
    s.peer("diagnostics.context", 1, b"\x80")
    s.call("activity.context", 1, b"\x80")
    s.error("activity.finish", [1, "invented"], diagnostic=b"invalid activity outcome")
    s.call("activity.finish", [1, "timed_out"], None)
    s.error("activity.result", [1, True], diagnostic=b"unknown activity")
    for handle, method, arg in ((2, "activity.result", [2, False]),
                                (3, "activity.result", [3, True]), (4, "activity.drop", 4)):
        s.call("trace.queue", dict(frame, operation="input.poll", track="input"), handle)
        s.call(method, arg, None)
    s.error("trace.worker_stage", dict(name="unsafe\nname", omitted=42))
    s.call("trace.worker_stage", dict(name=None, omitted=2), None)
    s.call("trace.worker_stage", dict(name="worker.ready", omitted=1), None)
    message = dict(level="Info", message="Worker online")
    s.peer("diagnostics.record", message)
    s.call("log.forward_with_stages",
           b'{"trace_stage":"discard","owner":"other"}\n{"trace_stage":"bad label"}\n'
           + json.dumps(message).encode()
           + b'\n{"trace_stage":"worker.sent","omitted":9000}\n{"trace_stage":"partial"}', None)
    s.error("trace.warning", dict(WARNING, plugin="other"))
    s.error("trace.warning", message, diagnostic=b"expected a warning or failure diagnostic")
    s.call("trace.warning", WARNING, None)

    def timeline(data):
        batch = json.loads(data)
        frame, start, stage, end, *rest = batch["events"]
        if (batch["dropped"] != 4096 + 3 or frame["plugin"] != OWNER
                or frame["operation"] != "video.presentation" or frame["track"] != "video"
                or frame["flow"] != frame["id"] or frame["parent"] is not None
                or [item["kind"] for item in [frame, start, stage, end]]
                != ["queued", "started", "stage", "finished"]
                or not all(item["id"] == frame["id"] for item in [start, stage, end])
                or start["at_ns"] < frame["at_ns"] or end["outcome"] != "timed_out"
                or stage["name"] != "encoder.submitted"):
            return False
        for i, outcome in enumerate(["failed", "completed", "interrupted"]):
            queued, done = rest[2*i:2*i+2]
            if not (queued["kind"] == "queued" and queued["track"] == "input"
                    and queued["id"] == queued["flow"] == done["id"]
                    and done["kind"] == "finished" and done["outcome"] == outcome):
                return False
        first, second, warning = rest[6:]
        return (all(item["kind"] == "worker_stage" and item["plugin"] == OWNER
                    and item["instance"] == frame["instance"] for item in [first, second])
                and [first["name"], second["name"]] == ["worker.ready", "worker.sent"]
                and warning["kind"] == "warning" and warning["plugin"] == OWNER
                and warning["action"] is None and warning["message"] == WARNING["warning"]
                and warning["audit_id"] == WARNING["audit_id"])

    s.call("trace.read", result=timeline)
    s.run(subset=True)


def _store(Scenario, directory):
    s = Scenario("logs", dict(owner=OWNER, directory=directory))
    s.call("directory", result=directory)
    s.call("factory.store", result=None)
    s.error("factory.peer", code=2, diagnostic=b"plugin diagnostic factory is already installed")
    s.call("set_minimum_level", [2, "warn"], None)
    s.call("set_minimum_level", [1, "debug"], None)
    s.call("record", dict(level="Info", message="filtered"), None)
    first = dict(plugin=OWNER, level="warn", timestamp_ms=7, message="Opening device",
                 operation=None, action=None, audit_id=None, outcome=None)
    s.error("submit", dict(first, plugin="other"), diagnostic=b"stored record conflicts with bound owner")
    s.call("submit", first, None)
    s.call("factory.record", WARNING, None)
    s.call("flush", result=None)
    s.call("status", result=dict(is_writer=True, healthy=True, dropped=0))

    def stored_warning(record):
        timestamp = record.pop("timestamp_ms")
        return type(timestamp) is int and timestamp > 0 and record == dict(
            plugin=OWNER, level="warn", operation=WARNING["operation"], action=WARNING["action"],
            audit_id=WARNING["audit_id"], message=WARNING["warning"],
            reason=WARNING["reason"], outcome=WARNING["outcome"])

    def snapshot(data):
        records = json.loads(data)
        return len(records) == 2 and records[0] == first and stored_warning(records[1])

    s.call("snapshot", result=snapshot)
    s.peer("logs.visit", first)
    s.peer("logs.visit", lambda data: stored_warning(json.loads(data)))
    s.call("visit", result=2)
    s.peer("logs.visit", lambda data: stored_warning(json.loads(data)), False)
    s.call("visit_reverse", result=1)
    s.run(subset=True)


def _collector(Scenario, directory):
    snapshots = []

    def collector(data):
        value = json.loads(data)
        snapshots.append(value["run"])
        return (value["schema"] == 1 and value["run"] and value["run"] == snapshots[0]
                and value["dropped"] == 0 and value["active"] == [] and value["incidents"] == [])

    s = Scenario("logs", dict(owner=OWNER))
    s.call("factory.peer", result=None)
    s.peer("logs.record", dict(owner=OWNER, diagnostic=WARNING))
    s.call("factory.record", WARNING, None)
    s.call("diagnostics.current", result=None)
    s.call("diagnostics.start", directory, collector)
    s.error("diagnostics.start", directory, 2, b"host diagnostics already started")
    s.call("diagnostics.current", result=collector)
    s.run(subset=True)


def run(Scenario):
    _scope(Scenario)
    _outcomes(Scenario)
    _metadata(Scenario)
    _trace(Scenario)
    _activities(Scenario)
    with TemporaryDirectory(dir=Path.cwd()) as private:
        _store(Scenario, str(Path(private) / "store"))
        _collector(Scenario, str(Path(private) / "collector"))
