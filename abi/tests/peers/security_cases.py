"""Host-controlled authorization, session callbacks and sandbox supervision."""
import json
import os


DOC = {"id": "example.document", "major": 1, "min_minor": 0}
SEAT = {"owner": "example.reader", "scope": "seat-a", "revision": 3}


def operation(name, interface=DOC["id"]):
    return {"interface": interface, "major": 1, "operation": name}


READ = operation("read")
WRITE = operation("write")
POLICY = {"rules": [{"operation": READ, "access": "ordinary"},
                    {"operation": WRITE, "access": "admin"}]}
REVIEW = {**SEAT, "request": {"required": [READ], "optional": [WRITE]}, "approved": [READ]}
CHECK = {"scope": SEAT["scope"], "operation": READ}


def _access(Scenario):
    rule = {"id": "both", "action": "confirm", "left": [READ], "right": [WRITE]}
    policy = {**POLICY, "combinations": [rule]}
    pair = {"grants": [READ, WRITE]}
    match = {"matches": [{"id": "both", "action": "confirm"}]}
    for domain, config in (("security", policy), ("sandbox", {"policy": policy})):
        s = Scenario(domain, config)
        s.call("combinations.review", {"grants": [READ]}, {"matches": [], "satisfied": True})
        s.call("combinations.review", pair, {**match, "satisfied": False})
        s.call("combinations.review", {**pair, "confirmed": ["both"]}, {**match, "satisfied": True})
        s.error("status", diagnostic=b"activation required")
        # Rule review cannot confer admin access on a User request.
        s.error("activate", {**REVIEW, "approved": [READ, WRITE], "confirmed": ["both"]},
                code=2, diagnostic=b"plugin interface: Denied")
        s.call("activate", REVIEW, True)
        s.run(subset=True)

    s = Scenario("security", POLICY)
    s.call("available", REVIEW["request"], [READ])
    # Even well-formed native metadata cannot supply an unregistered operation.
    unknown = operation("archive")
    native = {"scope": SEAT["scope"], "request": {"level": "root", "required": [unknown]},
              "approval": {"level": "root", "owner": "publisher:" + "1" * 64 + ":example.reader",
                           "revision": 3, "artifact": "2" * 64, "operations": [unknown]}}
    s.error("activate_native", native, code=2, diagnostic=b"plugin interface: Denied")
    s.error("activate", {**REVIEW, "approved": [READ, WRITE]}, code=2,
            diagnostic=b"plugin interface: Denied")
    s.call("activate", REVIEW, True)
    s.call("status", result={**SEAT, "active": True, "operations": [READ], "level": "user",
                             "granted": 0, "denied": 0})
    s.call("worker.network_audit", result=[])
    s.call("check", {**CHECK, "scope": "seat-b"}, "wrong_scope")
    s.call("check", CHECK, "granted")
    s.call("lease", CHECK, 0)
    s.call("lease.active", 0, True)
    route = {"owner": SEAT["owner"], "routes": [READ, WRITE], "interface": DOC}
    s.call("permits_service", {**route, "operation": "read"}, True)
    s.call("permits_service", {**route, "operation": "write"}, False)
    target = {"owner": "example.provider", "minimum": "user", "edits": "admin_only"}
    s.call("settings.access", target, "admin")
    s.call("permits_edit", {**route, "target": target, "operation": "streaming.settings.set.volume"}, False)
    payload = {"page": 42}
    s.error("dispatch", {**CHECK, "operation": WRITE, "payload": payload}, code=2,
            diagnostic=b"plugin interface: Denied")
    s.peer("security.dispatch", {**SEAT, "operation": READ, "payload": payload}, b"part\x00\xff")
    s.call("dispatch", {**CHECK, "payload": payload}, b"part\x00\xff")
    s.call("revoke", result=True)
    s.call("lease.active", 0, False)
    s.call("check", CHECK, "revoked")
    s.call("audit", result=lambda raw: [e["decision"] for e in json.loads(raw)["entries"]] ==
           ["wrong_scope", "granted", "granted", "granted", "unapproved", "unapproved", "granted", "revoked"])
    s.call("audit", result={"entries": [], "dropped": 0})
    s.run(subset=True)


def _sessions(Scenario):
    points = ["stream.input", "session.prepare", "session.event"]
    ops = [operation(p, "streaming.callback") for p in points]
    s = Scenario("security", {"rules": [{"operation": op, "access": "ordinary"} for op in ops]})
    s.call("activate", {**SEAT, "request": {"required": ops}, "approved": ops}, True)
    s.call("callbacks.permits", "stream.audio", False)
    s.call("callbacks.append", "stream.input", True)
    data = {"point": "stream.input", "data": [0, 255, 2]}
    s.peer("security.hook.stream.input", bytes(data["data"]), b"\0\xff\x03")
    s.call("callbacks.run", data, [0, 255, 3])
    stream = dict(session_id=2, generation=1, resuming=False, app_id=42, width=1280, height=720,
                  fps=60, bitrate_bps=1000000, codec="H264", bit_depth="Eight", chroma="Yuv420",
                  hdr_requested=False, audio=True, audio_duration_ms=5, controller=True, haptics_pcm=False)
    narrow = {"stream": stream, "scope": {"seats": ["seat-a"], "gamepad_slots": 3},
              "seat": "seat-a", "slots": 6}
    s.call("session.narrow", narrow, 2)
    s.call("session.narrow", {**narrow, "seat": "seat-b"}, None)
    action = {"target": "handler", "action": {"reply": "ok"}, "frame_observer": False}
    s.call("client.permits_action", action, True)
    s.call("client.permits_action", {**action, "frame_observer": True}, False)
    plan = dict(prefer_encoder=None, rumble_percent=75, haptics_percent=None,
                stick_deadzone=None, invert_left_y=None, invert_right_y=None)
    event = {"stream": stream, "phase": "connected"}
    for name, value, result in (("prepare", stream, plan), ("event", event, None)):
        reply = {"decision": {"disposition": "Fulfilled"}, "result": {"Ok": result}}
        s.peer("security." + name, value, reply)
        s.call("callbacks." + name, value, reply)
    s.call("callbacks.revoke", result=True)
    s.call("callbacks.permits", "session.event", False)
    s.call("callbacks.run", data, data["data"])
    s.run(subset=True)


def _delegation(Scenario):
    s = Scenario("security", POLICY)
    s.call("activate", REVIEW, True)
    receiver = {**SEAT, "owner": "example.editor", "request": {"level": "admin", "required": [WRITE]},
                "approved": [WRITE]}
    enter = {"entry": READ, "receiver": receiver, "timeout_ms": 60000}
    effect = {**CHECK, "operation": WRITE}
    check = {**effect, "floor": "admin"}
    s.call("chain.enter", {**enter, "refresh": True}, 1)
    s.call("chain.status", result=lambda data: json.loads(data)["hops"] == [
        {"owner": "example.reader", "level": "user", "entry": None, "reviewed": True},
        {"owner": "example.editor", "level": "admin", "entry": READ, "reviewed": True}])
    for owner, level, op in (("example.reader", "user", READ), ("example.editor", "admin", WRITE)):
        s.peer("security.refresh", {**SEAT, "owner": owner, "level": level, "operations": [op]}, True)
    s.call("chain.refresh", result=True)
    s.call("chain.check", check, "unapproved")
    s.call("chain.delegate", effect, True)
    s.call("chain.delegated", WRITE, True)
    s.call("chain.check", check, "granted")
    source = {"entry": READ, "source": {"configured": {"owner": "example.filter", "routes": [WRITE]}}}
    s.call("chain.contributed", {"sources": [source], "effect": check}, "unapproved")
    s.call("chain.complete", result=0)
    s.call("chain.enter", enter, 1)
    s.call("chain.delegated", WRITE, False)
    job = {**effect, "payload": {"page": 42}, "timeout_ms": 60000}
    approved = dict(job, entry=READ, origin=SEAT["owner"], origin_revision=3, origin_scope="seat-a",
                    receiver=receiver["owner"], revision=3)
    s.peer("security.defer_approve", approved, True)

    def receipt(data):
        key = json.loads(data)
        return len(key) == 16 and all(type(n) is int and 0 <= n < 256 for n in key)

    s.call("chain.defer", job, receipt)
    s.call("chain.revoke", result=True)
    s.call("chain.check", check, "revoked")
    s.call("chain.cancel", result=0)
    # A foreign receipt is rejected before dispatch.
    s.error("chain.run_deferred", [0] * 16, code=2, diagnostic=b"plugin interface: Denied")

    # Complete a separate call, then pass its opaque receipt back on the
    # issuing connection. Verify that neither receipt can run twice.
    def latest(replies):
        return replies["chain.defer"]

    s.error("chain.run_deferred", latest, code=2, diagnostic=b"plugin interface: Denied")
    s.call("chain.enter", enter, 1)
    s.peer("security.defer_approve", approved, True)
    s.call("chain.defer", job, receipt)
    s.error("chain.run_deferred", latest, code=2, diagnostic=b"call in progress")
    s.call("chain.complete", result=0)
    s.peer("security.defer_recheck", approved, True)
    s.peer("security.defer_dispatch", approved, b"payload\0\xff")
    s.call("chain.run_deferred", latest, b"payload\0\xff")
    s.error("chain.run_deferred", latest, code=2, diagnostic=b"plugin interface: Denied")
    s.run(subset=True)


def _native_metadata(Scenario):
    # These private, in-memory reviews select no operations. No worker image,
    # native startup consent, account or process is requested.
    owner = "publisher:" + "1" * 64 + ":fixture"
    approval = dict(level="root", owner=owner, revision=3, artifact="2" * 64, operations=[])
    review = dict(request=dict(level="root"), approval=approval)
    s = Scenario("security")
    s.call("activate_native", dict(review, scope="preview"), True)
    s.call("status", result=dict(owner=owner, level="root", scope="preview", revision=3,
                                 operations=[], active=True, granted=0, denied=0))
    s.call("revoke", result=True)
    s.run(subset=True)

    # Pin the exact role returned by resources. Malformed package material
    # cannot be verified by a launcher and this script never starts one.
    policy = dict(sandbox=dict(services=True, scoped=DOC))
    s = Scenario("sandbox", dict(policy=policy, native=dict(publisher_pem="fixture", signature=[0] * 64)))
    scope = None

    def pinned(data):
        nonlocal scope
        resources = json.loads(data)
        scope = resources["scope"]
        settings = json.loads(scope)["sandbox"]
        return (settings["scoped"] == DOC and settings["native"] is True
                and resources["paths"] is None and resources["operations"] == [])

    s.call("resources", result=pinned)
    s.error("activate_native", dict(review, scope="other"),
            diagnostic=b"native approval does not cover this role")

    def selected(replies):
        return dict(review, scope=json.loads(replies["resources"])["scope"])

    s.call("activate_native", selected, True)
    s.call("status", result=lambda data: json.loads(data) == dict(
        owner=owner, level="root", scope=scope, revision=3, snapshot=approval, active=True, confirmed=False))
    s.call("revoke", result=True)
    s.run(subset=True)


def _sandbox(Scenario):
    s = Scenario("sandbox", {"policy": POLICY, "refresh": True})
    s.call("resources", result={"scope": None, "paths": None, "operations": []})
    if os.name != "nt":
        s.error("select_account", {"uid": 0, "gid": 0}, diagnostic=b"workers require a non-root UID and GID")
        s.call("select_account", {"uid": 1234, "gid": 1234}, {"uid": 1234, "gid": 1234})
    s.call("available", REVIEW["request"], [READ])
    s.error("activate_native", REVIEW, diagnostic=b"execution mode does not match the configured deployment")
    s.call("activate", REVIEW, True)
    status = {**SEAT, "active": True, "confirmed": False, "level": "user",
              "snapshot": {"level": "user", "revision": 3, "operations": [READ]}}
    s.call("status", result=status)
    s.call("allows", READ, True)
    s.call("check", {**CHECK, "operation": WRITE}, "unapproved")
    s.call("permits", {"kind": "resolve", "interface": DOC}, True)
    s.call("permits", {"kind": "invoke", "interface": DOC, "operation": "write"}, False)
    s.call("permits", {"kind": "worker", "operation": "state"}, False)
    s.call("network_audit", result=[])
    s.peer("sandbox.refresh", status, True)
    s.call("refresh", result=True)
    s.peer("sandbox.refresh", status, False)
    s.call("refresh", result=False)
    s.call("allows", READ, False)
    s.call("status", result={**status, "active": False})
    s.error("spawn", code=2, diagnostic=b"worker approval withdrawn")
    warning = {"action": "FailOperation", "audit_id": None, "operation": "worker.refresh",
               "outcome": "This worker cannot start or continue. Its broker access has been withdrawn.",
               "reason": "The host withdrew the deployment approval", "warning": "Worker approval unavailable"}
    s.call("diagnostics", result={"dropped": 0, "entries": [warning]})
    s.call("diagnostics", result={"dropped": 0, "entries": []})
    s.call("audit", result=lambda data: json.loads(data)["entries"][-1]["decision"] == "revoked")
    s.run(subset=True)

    s = Scenario("sandbox")
    local = {"owner": "example.preview", "scope": "preview"}
    s.call("activate_local", local, True)
    s.call("allows", READ, False)
    s.peer("sandbox.image", {**local, "revision": 1, "level": "user", "confirmed": False, "active": True,
                             "snapshot": {"level": "user", "revision": 1, "operations": []}}, b"")
    s.error("spawn", diagnostic=b"empty verified worker image")
    s.error("spawn_native", diagnostic=b"execution mode does not match the approved deployment")
    s.error("active", diagnostic=b"worker not started")
    s.error("activation", diagnostic=b"worker not started")
    _no_channel(s, "")
    s.error("retire", {"report_exit": False, "timeout_ms": 100}, diagnostic=b"worker not started")
    s.call("revoke", result=True)
    s.call("refresh", result=False)
    s.run(subset=True)


def _no_channel(s, prefix):
    # Refusal must leave no usable IPC or pending lifecycle event.
    for method in ("confirm", "write", "exchange", "read", "close_input"):
        request = b"frame\x00\xff" if method == "write" else b""
        s.error(prefix + method, request, diagnostic=b"worker not started")


def _worker_policy(Scenario):
    # A private channel selection cannot silently reuse an approval for a different deployment.
    state = operation("state", "streaming.worker")
    policy = {"rules": [{"operation": state, "access": "ordinary"}], "sandbox": {"state": True}}
    review = {**SEAT, "request": {"required": [state]}, "approved": [state]}
    s = Scenario("sandbox", {"policy": policy})
    def state_scope(data):
        resources = json.loads(data)
        scope = json.loads(resources["scope"])
        return (resources["operations"] == [state] and resources["paths"] is None
                and scope["sandbox"]["state"] is True and scope["resources"] is None)
    s.call("resources", result=state_scope)
    s.error("activate", review, diagnostic=b"deployment scope does not match pinned resources")
    s.error("status", diagnostic=b"activation required")
    s.run(subset=True)

    # No executable is submitted. Test the exact refusal before the launcher starts.
    s = Scenario("security", policy)
    s.call("worker.resources", result={"scope": None, "operations": [state]})
    s.call("activate", review, True)
    s.error("worker.spawn", b"", code=2, diagnostic=b"missing verified worker image or identity")
    s.error("worker.active", diagnostic=b"worker not started")
    _no_channel(s, "worker.")
    s.error("worker.retire", diagnostic=b"worker not started")
    s.call("revoke", result=True)
    s.call("check", {**CHECK, "operation": state}, "revoked")
    s.run(subset=True)


def run(Scenario):
    _access(Scenario)
    _sessions(Scenario)
    _native_metadata(Scenario)
    _delegation(Scenario)
    _sandbox(Scenario)
    _worker_policy(Scenario)
