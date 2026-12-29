"""Real v4 private RPC. The only Admin operation is adding one to a test score."""
import json
import time

from layer_case import CALLER
from session_cases import ok
from streaming_sdk import SDKError
from transport import TIMEOUT, check, denied, encode

LAYER = dict(id="example.scale", major=1, min_minor=0)
SCORE = dict(id="example.score", major=1, min_minor=0)
ENTRY = dict(interface=LAYER["id"], major=1, operation="apply")
EFFECT = dict(interface=SCORE["id"], major=1, operation="inc")


def deferred(sdk, image):
    policy = dict(rules=[dict(operation=ENTRY, access="ordinary"), dict(operation=EFFECT, access="admin")],
                  sandbox=dict(scoped=LAYER, layer=True, services=True))
    with sdk.open("sandbox", dict(policy=policy)) as preview:
        resources = check(preview, "resources")
        assert resources["paths"] is None and resources["operations"] == []
        scope = resources["scope"]
        settings = json.loads(scope)["sandbox"]
        assert settings["scoped"] == LAYER and settings["layer"] and settings["services"]
        assert not settings["native"] and not settings["state"] and not settings["settings"]
    receiver = dict(owner="example.layer", scope=scope, revision=1)
    status = dict(receiver, active=True, confirmed=False, level="admin",
                  snapshot=dict(level="admin", revision=1, operations=[EFFECT]))
    origin = dict(owner=CALLER, scope="client", revision=2)
    expected = dict(origin=CALLER, origin_scope="client", origin_revision=2,
                    receiver=receiver["owner"], scope=scope, revision=1, entry=ENTRY,
                    interface=SCORE, operation="inc")
    approvals, rechecks, effects, forwards = [], [], [], []
    selected = []

    def host(name, data):
        args = json.loads(data)
        if name == "sandbox.image":
            assert args == status and not selected
            selected.append(True)
            return image.read_bytes()
        if name == "security.forward":
            n = (7, 10)[len(forwards)]
            assert args == dict(origin=CALLER, receiver=receiver["owner"], interface=LAYER,
                                payload=str(n), operation="apply"), args
            forwards.append(n)
            return encode({"Ok": ok(f" {n + 1} ")})
        n = int(args["payload"])
        assert n in (20, 21, 30, 40, 50, 60)
        assert args == dict(expected, payload=" 30 " if n == 30 else str(n)), args
        if name == "security.worker.defer_approve":
            approvals.append(n)
            return encode(None if n == 50 else TIMEOUT * 1000)
        assert n in approvals and n != 50
        if name == "security.worker.defer_recheck":
            rechecks.append(n)
            return encode(n != 40)
        assert name == "security.worker.defer_dispatch" and n in rechecks and n != 40
        assert n not in effects
        effects.append(n)
        return encode({"Ok": ok(f" {n + 1} ")})

    with sdk.open("sandbox", dict(policy=policy), host) as worker:
        request = dict(receiver, request=dict(required=[EFFECT]), approved=[EFFECT])
        denied(worker, "activate", request, "plugin interface: Denied")
        request["request"]["level"] = "admin"
        assert worker.call_json("activate", request) is True
        assert check(worker, "spawn") is True and selected
        assert check(worker, "activation") == status
        denied(worker, "write", "test", "raw I/O disabled on scoped workers")
        upstream = dict(origin, request={}, approved=[])
        exchange = dict(origin=upstream, operation="apply", payload="9", timeout_ms=TIMEOUT * 1000)
        denied(worker, "exchange", exchange, "plugin interface: Denied")
        assert not approvals and not forwards
        upstream.update(request=dict(required=[ENTRY]), approved=[ENTRY])

        def apply(n):
            try:
                return worker.call_json("exchange", dict(exchange, payload=str(n)))
            except SDKError as error:
                raise AssertionError((n, approvals, rechecks, effects,
                                      check(worker, "diagnostics"))) from error

        assert apply(0) == ok("100")
        assert check(worker, "activation") == dict(status, confirmed=True)
        assert apply(7) == ok(" 8 ")
        assert apply(9) == ok("22")
        for n in (20, 30, 40, 50, 60):
            if n == 50:
                assert apply(n) == ok("0")
                continue
            assert apply(n) == ok("1")
            deadline = time.monotonic() + TIMEOUT
            while True:
                time.sleep(.02)
                reply = apply(99)
                if reply == ok("1"):
                    break
                assert reply == ok("0") and time.monotonic() < deadline, reply
        assert worker.call_json("retire", dict(report_exit=True, timeout_ms=TIMEOUT * 1000)) == dict(
            success=True, code=0)
        assert check(worker, "status") == dict(status, active=False, confirmed=True)
    assert forwards == [7, 10] and approvals == [20, 21, 30, 40, 50, 60]
    assert rechecks == [20, 30, 40, 60] and effects == [20, 30, 60]
    return dict(protocol="streaming.interface-layer.v4", forwarded=forwards, submitted=approvals,
                rechecked=rechecks, dispatched=effects, replay_denied=4, busy=4)
