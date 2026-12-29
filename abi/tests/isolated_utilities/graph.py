"""An owner-authorized four-entry graph with independent calculator and consumer."""
from collections import Counter
from contextlib import contextmanager
import json
import os
from pathlib import Path
import tempfile

from session_cases import ok
from streaming_sdk import SDKError
from transport import check, connected, denied, encode, mailbox

MATH = dict(id="example.math", major=1, minor=1, operations=["inc", "skip"])
ENTRY = dict(interface=MATH["id"], major=1, operation="inc")
CALLER = "builtin:hostapp"
TOPIC = dict(name="score")
CATALOG = [dict(MATH, operations=["inc"])] + [
    dict(id="streaming." + key, major=1, minor=0, client_crate="streaming-host-sdk", operations=ops)
    for key, ops in (("catalog", ["list"]), ("events", ["read.score", "publish.score"]),
                     ("hooks", ["compute"]))
]
GRANTS = [dict(interface=item["id"], major=1, operation=op)
          for item in CATALOG for op in item["operations"]]


@contextmanager
def graph(sdk, domain, provider):
    hook = dict(name="compute", timeout_ms=3000, participants=[ENTRY])
    topic = dict(TOPIC, capacity=1)
    if domain == "broker":
        with sdk.open("broker", dict(caller="hostapp", grants=GRANTS), provider) as manager:
            assert manager.call_json("builtin", dict(owner="demo", descriptor=MATH)) is None
            assert manager.call_json("hook", hook) is None
            assert manager.call_json("topic", topic) is None
            assert check(manager, "activate") is None
            yield manager, "service."
        return
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "session.json"
        entry = dict(builtin="demo", interface=MATH["id"], major=1)
        config = dict(providers=[entry], hooks=[dict(hook, participants=[dict(ENTRY, min_minor=0)])],
                      topics=[topic])
        if getattr(os, "geteuid", lambda: 1)() == 0:
            config["worker_account"] = dict(uid=65534, gid=65534)
        path.write_bytes(encode(config))
        builtins = [dict(name="demo", descriptor=MATH)]
        session = dict(path=str(path), caller="hostapp", grants=GRANTS, builtins=builtins)
        with sdk.open("packages", dict(session=session), provider) as manager:
            assert check(manager, "session.load") is None
            assert manager.call_json("session.provider_owner", [MATH["id"], 1]) == "builtin:demo"
            yield manager, "session.service."
            assert check(manager, "session.close") is None
            denied(manager, "session.provider_owner", [MATH["id"], 1], "load the session graph first")


def expected(start, numbers):
    a, b, _, d = numbers
    event = dict(sequence=start+2, payload=d, publisher=CALLER)
    return [
        {"Ok": CATALOG[:3]}, [{"Ok": desc} for desc in CATALOG], {"Ok": True},
        {"Ok": [dict(ENTRY, reply={"Ok": ok(a + 1)})]},
        {"Ok": [dict(ENTRY, reply={"Ok": ok(b + 1)})]},
        {"Ok": start+1}, {"Ok": start+2}, {"Ok": event},
        dict(after=start+2, result={"Ok": dict(event=event, missed=1)}),
        dict(after=start+2, result={"Ok": None}),
    ]


def denied_deferred(call, request):
    # Built-in calls have no private worker receipt queue. Neither a matching
    # immediate grant nor an active application operation can create one.
    refused = []
    for suffix, value in (("", 52), ("_raw", " 52 ")):
        for name, fields in (("defer", dict(input=value)), ("run_deferred", dict(id=[1] * 16))):
            method = name + suffix
            assert call(method, dict(request, **fields)) == {"Err": "Denied"}
            refused.append(method)
    return refused


def owner_calls(call):
    # Owner-level typed APIs share the same graph as the independent consumer.
    requirement = dict(id=MATH["id"], major=1, min_minor=1)
    request = dict(interface=requirement, operation="inc")
    assert call("resolve", requirement) == {"Ok": CATALOG[0]}
    assert call("available", request) == {"Ok": True}
    assert call("call", dict(request, operation="skip", input=2)) == {"Err": "Denied"}
    assert call("call", dict(request, input=18)) == {"Ok": 19}
    assert call("call_reported", dict(request, input=29)) == {"Ok": ok(30)}
    assert call("invoke_raw", dict(request, input=" 35 ")) == {"Ok": "36"}
    assert call("invoke_reported_raw", dict(request, input="46")) == {"Ok": ok("47")}
    denied_deferred(call, request)
    values = [
        call("catalog.list", None), call("catalog.discover", 8),
        call("hook.available", dict(name="compute")),
        call("hook.broadcast", dict(name="compute", input=41)),
        call("hook.chain", dict(name="compute", input=7)),
        call("topic.publish", dict(TOPIC, input=12)), call("topic.publish", dict(TOPIC, input=42)),
        call("topic.latest", TOPIC), call("topic.next", dict(TOPIC, after=0)),
        call("topic.next", dict(TOPIC, after=2)),
    ]
    assert values == expected(0, [41, 7, 12, 42]), values
    return values


def consumer(sdk, pipe, call):
    # The public state broker receives exactly one frame per dispatch. Its
    # callbacks can select only bounded operations in this private test graph.
    routes = {(d["id"], op) for d in CATALOG for op in d["operations"]}
    seen = Counter()
    live = True

    def serve(method, data):
        request = json.loads(data)
        seen[method] += 1
        if method == "broker.active":
            return encode(live)
        if method == "broker.allows":
            if "resolve" in request:
                return encode(any(name == request["resolve"]["id"] for name, _ in routes))
            return encode("invoke" in request and
                          (request["invoke"]["id"], request["operation"]) in routes)
        assert live and request["call"] is None
        interface = request["interface"]
        assert interface["major"] == 1 and interface["min_minor"] in (0, 1)
        if method == "broker.resolve":
            return encode(call("resolve", interface))
        assert method in ("broker.invoke", "broker.invoke_reported")
        op = request["operation"]
        assert (interface["id"], op) in routes
        assert isinstance(request["input"], str) and len(request["input"]) <= 256
        method = "invoke_raw" if method == "broker.invoke" else "invoke_reported_raw"
        return encode(call(method, dict(interface=interface, operation=op, input=request["input"])))

    with sdk.open("state", dict(channel="broker"), serve) as relay:
        for _ in range(18):
            size = pipe.read(4)
            frame = size + pipe.read(int.from_bytes(size, "big"))
            pipe.write(relay.call("broker.dispatch", frame))
        live = False
        try:
            relay.call("broker.dispatch", frame)
        except SDKError as error:
            assert str(error) == "worker frame rejected"
        else:
            raise AssertionError("worker requests continued after retirement")
    assert seen["broker.active"] == 19 and seen["broker.allows"] > 18, seen
    assert seen["broker.resolve"] == 3 and seen["broker.invoke_reported"] == 1, seen
    result = pipe.frame()["observations"]
    assert result == expected(2, [26, 37, 44, 99]), result
    return result


@contextmanager
def calculator_process(sdk, spawn, domain, seen):
    with spawn("D") as pipe, connected(sdk, pipe, MATH, CALLER) as (calculator, _):
        def provider(method, payload):
            assert method == ("provider.call" if domain == "broker" else "demo.provider.call")
            record = json.loads(payload)
            request = dict(operation="inc", input=record["input"])
            wanted = dict(request, caller=CALLER)
            if domain == "broker":
                wanted.update(dict(ENTRY, owner="demo"))
            assert record == wanted
            seen.append(record["input"])
            report = calculator.call_json("worker.exchange", request)["Ok"]
            assert report["decision"] == dict(disposition="Fulfilled")
            reply = json.loads(report["result"]["Ok"])
            assert reply == record["input"] + 1
            return encode(ok(reply))

        yield provider


def exercise(sdk, spawn, domain):
    seen = []
    with mailbox(lambda: calculator_process(sdk, spawn, domain, seen)) as provider:
        with graph(sdk, domain, provider) as (manager, prefix):
            def call(method, argument):
                return manager.call_json(prefix + method, argument)

            owner_values = owner_calls(call)
            with spawn("I") as caller:
                worker_values = consumer(sdk, caller, call)
    assert seen == [18, 29, 35, 46, 41, 7, 26, 37, 52, 61, 91, 31], seen
    return dict(visible=[entry["id"] for entry in CATALOG], calculator_inputs=seen,
                owner=owner_values[-2], consumer=worker_values[-2])


def broker(sdk, spawn):
    return exercise(sdk, spawn, "broker")


def packages(sdk, spawn):
    return exercise(sdk, spawn, "packages")
