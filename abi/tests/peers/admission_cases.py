"""Host-owned policy, evidence, and callback transports. No real sockets or drivers."""
import json
import os
from struct import pack


DENIED = "AUTHORIZATION_DENIED"
PLUGIN = "fixture.preview"


def wire(value):
    return json.dumps(value, separators=(",", ":")).encode()


def admission(Scenario):
    s = Scenario("admission", dict(session=True, plugin=PLUGIN, component="preview",
                                   publish_audit=True, diagnostic_callback=True))
    target = dict(kind="session", serial=1)
    s.call("target", result=target)
    s.call("policy", result=7)
    core = [] if os.name == "nt" else [dict(id="linux.vibeshine-drm", requirement="required")]
    s.call("driver.core", result=core)
    s.call("driver.name", "linux.vibeshine-drm", "Vibeshine VKMS")
    s.call("driver.linux_module", "linux.module.preview", "preview")
    s.call("driver.inspect", "fixture.unknown", dict(
        state="unregistered", version=None,
        detail="The host has no trusted probe or setup procedure for this driver."))
    for requirement, eligible, action in (("required", False, "FailOperation"),
                                           ("optional", True, "Degrade")):
        s.peer("admission.diagnostic", lambda raw, a=action:
               json.loads(raw)["operation"] == "driver.dependencies"
               and json.loads(raw)["action"] == a)
        s.call("driver.available", [dict(id="fixture.unknown", requirement=requirement)], eligible)

    # Compare the journal with the exact events published before enforcement.
    events = []

    def expect_event(reason, decision):
        def check(raw):
            event = json.loads(raw)
            events.append(event)
            return (event["target"] == target and event["plugin"] == PLUGIN
                    and event["component"] == "preview" and event["policy"] == 7
                    and event["reason"] == reason and event["audit_id"] == len(events)
                    and event["decision"] == decision)
        s.peer("admission.audit", check)

    reason = "ENCODER_NO_VIABLE_BACKEND"
    condition = dict(reason=reason)
    s.error("report", dict(condition, evidence="verified_security_violation"),
            diagnostic=lambda raw: b"unknown field" in raw and b"evidence" in raw)
    expect_event(reason, "needs_evidence")
    s.call("report", condition, None)
    for index, candidates, decision in (
        (2, [], "needs_evidence"),
        (3, [dict(name="software", status="available")], {"use_fallback": "software"}),
    ):
        expect_event(reason, decision)
        evidence = dict(fallbacks=dict(complete=bool(candidates), candidates=candidates))
        s.call("assess", dict(condition=condition, evidence=evidence),
               dict(audit_id=index, decision=decision))
    s.call("enforcement", result=None)
    expect_event(DENIED, "terminate")
    receipt = dict(target=target, reason=DENIED, audit_id=4)
    s.peer("admission.enforce", receipt)
    s.call("withdraw", result=dict(audit_id=4, decision="terminate"))
    s.call("settle", result=receipt)
    s.call("enforcement", result=dict(action=receipt, delivered=True))
    s.call("delivery_failures", result=0)
    s.call("audit", result=lambda raw: json.loads(raw) == events
           and events[0]["evidence"] == "component_report"
           and events[-1]["evidence"] == "verified_security_violation")
    s.run(subset=True)


def deadline(Scenario):
    # A one-entry journal can evict the observation. Its audit ID must still
    # accompany the timeout, even if a component sends a different report.
    s = Scenario("admission", dict(capacity=1, deadline_ms=0))
    pending = "ENCODER_NO_VIABLE_BACKEND"
    timeout = "STREAM_PREPARATION_DEADLINE_EXCEEDED"
    s.call("assess", dict(condition=dict(reason=pending), evidence="observation"),
           dict(audit_id=1, decision="needs_evidence"))
    s.call("report", dict(reason="AUTH_INVALID"), None)
    receipt = dict(target=dict(kind="request", serial=1), reason=timeout, audit_id=3)
    s.peer("admission.enforce", receipt)
    s.call("assess", dict(condition=dict(reason=timeout), evidence="deadline"),
           dict(audit_id=3, decision="reject"))
    s.call("audit", result=lambda raw: len(events := json.loads(raw)) == 1
           and events[0]["audit_id"] == 3 and events[0]["decision"] == "reject"
           and events[0]["evidence"] == dict(deadline=dict(reason=pending, audit_id=1)))
    s.run(subset=True)


def bound_network(Scenario):
    s = Scenario("admission", dict(plugin=PLUGIN))
    s.peer("network.grants", {}, dict(plugin="other"))
    s.error("network.open", diagnostic=b"network grants differ from bound plugin identity")
    s.peer("network.grants", {}, dict(plugin=PLUGIN))
    s.call("network.open", result=None)
    s.error("network.call", b"audit\n", diagnostic=b"read the admission journal directly")
    address = "127.0.0.1:9001"
    request = b"connect_udp\n" + wire(dict(address=address, purpose="Preview"))
    s.call("network.call", request, dict(status="denied", reason=DENIED, audit_id=1))
    s.call("audit", result=lambda raw: len(events := json.loads(raw)) == 1
           and events[0]["plugin"] == PLUGIN and events[0]["reason"] == DENIED
           and events[0]["audit_id"] == 1
           and events[0]["evidence"]["endpoint"] == dict(operation="connect_udp", peer=address))
    s.call("network.close", result=True)
    s.error("network.call", request, diagnostic=b"network is closed")

    # Refuse an invalid host grant before reaching the listener implementation.
    s.peer("admission.grants", PLUGIN, dict(bind=address, peers=[], purpose=" "))
    s.error("exchange.listen", diagnostic=lambda raw: b"purpose" in raw.lower())
    s.error("exchange.serve", diagnostic=b"listener required")
    s.call("exchange.close", result=False)
    s.run(subset=True)


def denied_opens(Scenario):
    # Provision no grants. Neither a socket nor a callback transport may open.
    s = Scenario("network")
    s.peer("network.grants", {}, dict(plugin=PLUGIN))
    audit = []
    for method in ("connect_tcp", "connect_udp", "listen_tcp", "listen_persistent_tcp",
                   "serve_rtsp", "connect_tcp_with", "connect_udp_with"):
        number = len(audit) + 1
        request = dict(address="127.0.0.1:9001", purpose=f"  Preview {number}  ")
        s.call(method, request, dict(status="denied", reason=DENIED, audit_id=number))
        audit.append(dict(plugin=PLUGIN, reason=DENIED, audit_id=number, purpose=f"Preview {number}"))

    # The worker receives the identical policy and a length-prefixed denial.
    message = wire({"Open": dict(transport="Udp", peer="127.0.0.1:9002", purpose="Worker preview")})
    header = pack(">I", len(message))
    for chunk in (b"\x01", header[:1], header[1:], message):
        s.peer("network.worker.read", len(chunk), chunk)
    number = len(audit) + 1
    denied = wire({"Err": {"Denied": dict(reason=DENIED, audit_id=number)}})
    s.peer("network.worker.write", pack(">I", len(denied)), 4)
    s.peer("network.worker.write", denied, len(denied))
    s.peer("network.worker.flush")
    s.peer("network.worker.read", 1, b"")
    s.call("worker.serve", result=None)
    audit.append(dict(plugin=PLUGIN, reason=DENIED, audit_id=number, purpose="Worker preview"))
    s.call("audit", result=audit)
    s.run(subset=True)


def transports(Scenario):
    tcp = dict(address="127.0.0.1:9001", purpose="Preview control")
    udp = dict(address="127.0.0.1:9002", purpose="Preview frames")
    local = "127.0.0.1:10002"
    s = Scenario("network")
    s.peer("network.grants", {}, dict(plugin=PLUGIN, tcp=[tcp["address"]], udp=[udp["address"]]))
    s.peer("network.tcp_open", dict(tcp, id=1))
    s.call("connect_tcp_with", tcp, dict(id=1, status="ok", peer=tcp["address"], local=None))
    s.peer("network.authorize_upgrade", 1, False)
    s.error("upgrade_tcp.1", code=2, diagnostic=b"host declined TCP protocol upgrade")
    s.peer("network.send.1", b"a\x00b\xff", 2)
    s.call("send.1", b"a\x00b\xff", 2)
    s.peer("network.send.1", b"b\xff", 2)
    s.call("send.1", b"b\xff", 2)
    s.peer("network.flush.1")
    s.call("flush.1", result=None)

    # A bad callback length fails the operation and leaves the handle usable.
    s.peer("network.recv.1", 1, b"ab")
    s.error("recv.1", 1, code=2, diagnostic=lambda raw:
            json.loads(raw) == dict(status="io", kind="InvalidData", os_code=None))
    s.error("try_recv.1", 2, code=3, diagnostic=b"unsupported operation")
    s.peer("network.recv.1", 2, b"\x00\xff")
    s.call("recv.1", 2, b"\x00\xff")
    s.peer("network.close.1")
    s.call("close.1", result=None)
    s.error("send.1", b"stale", diagnostic=b"unknown network handle")

    s.peer("network.udp_open", dict(udp, id=2), local)
    s.call("connect_udp_with", udp, dict(id=2, status="ok", peer=udp["address"], local=local))
    s.peer("network.recv.2", 32, b"")
    s.call("recv.2", 32, b"")
    s.peer("network.send.2", b"\0", 1)
    s.call("send.2", b"\0", 1)
    s.peer("network.close.2")  # endpoint destruction also retires live transports
    s.run(subset=True)


def run(Scenario):
    admission(Scenario)
    deadline(Scenario)
    bound_network(Scenario)
    denied_opens(Scenario)
    transports(Scenario)
