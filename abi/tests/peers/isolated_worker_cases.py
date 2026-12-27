"""Opt-in Linux qualification with an isolated echo worker and no device or network grants."""
import json
import os
from pathlib import Path


REQUIREMENT = dict(id="example.echo", major=1, min_minor=0)
ECHO = dict(interface=REQUIREMENT["id"], major=1, operation="echo")


def _deployment(Scenario, domain, image, scoped):
    sandbox = domain == "sandbox"
    prefix = "" if sandbox else "worker."
    policy = {}
    operations = []
    if scoped:
        operations = [ECHO]
        policy = dict(rules=[dict(operation=ECHO, access="ordinary")],
                      sandbox=dict(scoped=REQUIREMENT, services=True))
    config = {"policy": policy} if sandbox else policy

    # The sandbox pins its private service selection into an opaque deployment
    # scope. Re-open exactly the reviewed configuration with that scope.
    scope = "echo"
    if sandbox and scoped:
        def review(raw):
            nonlocal scope
            resources = json.loads(raw)
            scope = resources["scope"]
            selected = json.loads(scope)["sandbox"]
            return (selected["scoped"] == REQUIREMENT and selected["services"] is True
                    and selected["native"] is False and resources["operations"] == []
                    and resources["paths"] is None)
        s = Scenario(domain, config)
        s.call("resources", result=review)
        s.run(subset=True)

    s = Scenario(domain, config)
    identity = dict(owner="example.provider", scope=scope, revision=1)
    status = dict(identity, active=True, confirmed=False, level="user",
                  snapshot=dict(level="user", revision=1, operations=operations))
    s.call("activate", dict(identity, request=dict(required=operations), approved=operations), True)
    if sandbox:
        s.peer("sandbox.image", status, image)
        s.call("spawn", result=True)
        s.call("activation", result=status)
    else:
        s.call("worker.spawn", image, True)
    s.call(prefix + "active", result=True)
    if scoped:
        _scoped(s, prefix)
    else:
        _direct(s, prefix)
    if sandbox:
        s.call("activation", result=dict(status, confirmed=True))
    if not scoped:
        s.call(prefix + "close_input", result=True)
    s.call(prefix + "retire", result={"success": True, "code": 0})
    s.error(prefix + "active", diagnostic=b"worker not started")
    s.call("status", result=lambda raw: json.loads(raw)["active"] is False)
    s.run(subset=True, wait_for_data=not scoped)


def _scoped(s, prefix):
    s.error(prefix + "write", b"raw", diagnostic=b"raw I/O disabled on scoped workers")
    s.error(prefix + "confirm", diagnostic=b"raw I/O disabled on scoped workers")
    origin = dict(owner="example.caller", scope="client", revision=2, request={}, approved=[])
    request = dict(origin=origin, operation="echo", payload="denied", timeout_ms=5000)
    s.error(prefix + "exchange", request, code=2, diagnostic=b"plugin interface: Denied")
    approved = dict(origin, request=dict(required=[ECHO]), approved=[ECHO])
    for payload in ('{"index":1}', 'line\n"é"\0世界'):
        expected = dict(result={"Ok": payload}, decision={"disposition": "Fulfilled"})
        s.call(prefix + "exchange", dict(request, origin=approved, payload=payload), expected)
    s.error(prefix + "read", diagnostic=b"raw I/O disabled on scoped workers")


def _direct(s, prefix):
    # Each response is exactly one byte, so a successful nonempty poll
    # cannot be a partial response. Only confirm after the handshake.
    s.call(prefix + "write", b"\xff", True)
    s.call(prefix + "read", result=b"\xff")
    s.call(prefix + "confirm", result=True)
    s.call(prefix + "write", b"\x00\x01\xffx\n\x00", True)
    s.call(prefix + "read", result=b"\x00")


def run(Scenario):
    if os.environ.get("STREAMING_WORKER_SCENARIO") != "1":
        return
    image = Path("worker-echo").read_bytes()
    for domain in ("sandbox", "security"):
        _deployment(Scenario, domain, image, True)
        _deployment(Scenario, domain, image, False)
