"""Exercise actual worker framing on child stdin/stdout, with no private grants."""
import json
import os
from struct import pack


def _text(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def _frame(value):
    payload = _text(value).encode()
    return pack(">I", len(payload)) + payload


def _exchange(s, incoming, outgoing, *, stderr=None):
    # The native SDK flushes each wire message. Other runtimes may buffer their
    # peer transcripts independently, so check frame order then remove only those
    # exact binary sequences. Scenario checks everything left, including EOF.
    def check(stdout):
        remainder = bytearray()
        for expected in outgoing:
            before, frame, stdout = stdout.partition(_frame(expected))
            assert frame, (expected, before)
            remainder.extend(before)
        return bytes(remainder) + stdout

    s.run(subset=True, stdin=b"".join(map(_frame, incoming)), stdout=check, stderr=stderr)


def _done(value):
    return dict(result={"Ok": value}, decision={"disposition": "Fulfilled"})


def raw_refusal():
    # The provider replied successfully on the wire. Its typed answer was
    # false, and the original explanation must survive the broker hop.
    warning = dict(warning="Label unavailable", reason="Unknown label",
                   outcome="No title was assigned", operation="labels.lookup",
                   action="FailOperation", audit_id=121)
    return dict(result={"Ok": "false"},
                decision=dict(disposition={"Changed": "FailOperation"}, explanation=warning))


def _requirement(name):
    return dict(id=name, major=1, min_minor=0)


def _descriptor(name, operation):
    return dict(id=name, major=1, minor=0, operations=[operation])


API = "example.stream"
DESC = _descriptor(API, "label")
TEXT = "画面\0 / 24p\n"


def _caller(Scenario):
    s = Scenario("interfaces", {"channel": "stdio"})
    outgoing, incoming = [], []

    def rpc(request, response):
        outgoing.append(request)
        incoming.append({"Ok": response})

    def invoke(name, operation, payload, result, reported=False):
        key = "InvokeReported" if reported else "Invoke"
        rpc({key: dict(interface=_requirement(name), operation=operation, payload=payload)},
            {"InvokedReported" if reported else "Invoked": result})

    route = dict(interface=_requirement(API), operation="label")
    resolve = {"Resolve": {"interface": route["interface"]}}
    rpc(resolve, {"Resolved": {"Ok": DESC}})
    s.call("resolve", route["interface"], {"Ok": DESC})
    rpc(resolve, {"Resolved": {"Ok": DESC}})
    s.call("available", route, {"Ok": True})

    # The caller can see a route but still be denied at dispatch.
    invoke(API, "label", "7", {"Err": "Denied"})
    s.call("call", dict(route, input=7), {"Err": "Denied"})
    invoke(API, "label", "8", {"Ok": _text(TEXT)})
    s.call("call", dict(route, input=8), {"Ok": TEXT})
    invoke(API, "label", TEXT, {"Ok": "plain\ttext"})
    s.call("invoke_raw", dict(route, input=TEXT), {"Ok": "plain\ttext"})

    for raw in (False, True):
        payload = TEXT if raw else 32
        answer = TEXT if raw else {"rate": 24}
        wire = answer if raw else _text(answer)
        invoke(API, "label", TEXT if raw else "32", {"Ok": _done(wire)}, reported=True)
        s.call("invoke_reported_raw" if raw else "call_reported",
               dict(route, input=payload), {"Ok": _done(answer)})

        # No enclosing scoped invocation means submission must fail locally.
        s.call("defer_raw" if raw else "defer", dict(route, input=payload), {"Err": "Denied"})
        receipt = list(range(16)) if raw else list(reversed(range(16)))
        request = dict(route, id=receipt)
        # The broker owns receipt validity. A stale receipt must not be retried.
        result = {"Err": "Denied"} if raw else {"Ok": _done(wire)}
        rpc({"RunDeferred": request}, {"InvokedReported": result})
        s.call("run_deferred_raw" if raw else "run_deferred", request,
               {"Err": "Denied"} if raw else {"Ok": _done(answer)})

    catalog = "streaming.catalog"
    invoke(catalog, "list", "null", {"Ok": _text([DESC])})
    s.call("catalog.list", None, {"Ok": [DESC]})
    page = [_descriptor("example." + name, "read") for name in ("audio", "input", "panel")]
    invoke(catalog, "list", "null", {"Ok": _text(page)})
    invoke(catalog, "list", _text(["example.panel", 1]), {"Ok": _text([DESC])})
    s.call("catalog.discover", 5, [{"Ok": item} for item in page + [DESC]])

    hooks = "streaming.hooks"
    rpc({"Resolve": {"interface": _requirement(hooks)}},
        {"Resolved": {"Ok": _descriptor(hooks, "titles")}})
    s.call("hook.available", {"name": "titles"}, {"Ok": True})
    participant = dict(interface=API, major=1, operation="label")
    for mode in ("broadcast", "chain"):
        request = _text(dict(mode=mode, payload="7"))
        replies = [dict(participant, reply={"Ok": _done(_text(TEXT))})]
        invoke(hooks, "titles", request, {"Ok": _text(replies)})
        s.call("hook." + mode, dict(name="titles", input=7),
               {"Ok": [dict(participant, reply={"Ok": _done(TEXT)})]})

    events = "streaming.events"
    invoke(events, "publish.title", _text(TEXT), {"Ok": "6"})
    s.call("topic.publish", dict(name="title", input=TEXT), {"Ok": 6})
    event = dict(sequence=6, publisher=API, payload=TEXT)
    wire = _text(dict(event, payload=_text(TEXT)))
    invoke(events, "read.title", "null", {"Ok": wire})
    s.call("topic.latest", dict(name="title"), {"Ok": event})
    invoke(events, "read.title", "3", {"Ok": wire})
    s.call("topic.next", dict(name="title", after=3),
           dict(after=6, result={"Ok": dict(event=event, missed=2)}))
    invoke(events, "read.title", "6", {"Ok": "null"})
    s.call("topic.next", dict(name="title", after=6), dict(after=6, result={"Ok": None}))
    _exchange(s, incoming, outgoing)


def _serve(Scenario, method, *, multiple=False):
    s = Scenario("interfaces", {"lifecycle": True})
    layer = method.startswith("layer.")
    raw = method.endswith("_raw")
    protocol = "streaming.interface-layer.v4" if layer else "streaming.interfaces.v4"
    route = dict(caller="example.client", operation="label")
    payload = TEXT if raw else " [ 1,  2 ] "
    args = dict(route, input=TEXT if raw else [1, 2])
    descriptor = DESC
    config = DESC
    if multiple:
        descriptor = config = dict(DESC, operations=["label", "count"])
    if method == "observer.serve":
        descriptor = dict(id="streaming.virtual-screen.capture-observer", major=1, minor=0,
                          client_crate="streaming-host-sdk", operations=["observe"])
        config = b""
        route = dict(caller="vibeshine-core", operation="observe")
        args = dict(attempt=9, source=dict(card=0, connector=1), event=dict(stage="before"))
        payload = _text(args)
    incoming = [dict(id=list(range(16)), request=dict(route, payload=payload))]
    outgoing = [dict(protocol=protocol, descriptor=descriptor)]
    s.peer("worker.initialize", None)
    if method == "observer.serve":
        s.peer("observer.observe", args, _done(None))
        outgoing.append(_done("null"))
    elif method == "layer.serve_method":
        s.peer("layer.handle", args, {"return": _done(3)})
        outgoing.append({"Return": _done("3")})
        if multiple:
            second = dict(route, operation="count")
            incoming.append(dict(id=list(range(16, 32)), request=dict(second, payload="4")))
            s.peer("layer.handle", dict(second, input=4), {"return": _done(5)})
            outgoing.append({"Return": _done("5")})
    elif layer:
        suffix = "_raw" if raw else ""
        forwarded = "modified:" + TEXT if raw else payload
        s.peer("layer.before" + suffix, args, {"forward": forwarded} if raw else "original")
        outgoing.append({"Forward": forwarded})
        result = {"Ok": "raw response\0" if raw else " 3 "}
        incoming.append(result)
        s.peer("layer.after" + suffix, dict(route, result=result), "relay")
        outgoing.append("Relay")
    else:
        s.peer("provider.call_raw" if raw else "provider.call", args, _done(TEXT))
        outgoing.append(_done(TEXT if raw else _text(TEXT)))
        if raw:
            for index, (value, response) in enumerate([("missing", raw_refusal()),
                                                        ("found", _done("true"))], start=1):
                incoming.append(dict(id=[index] * 16, request=dict(route, payload=value)))
                s.peer("provider.call_raw", dict(route, input=value),
                       dict(response, observed_success=value == "found"))
                outgoing.append(response)
    s.peer("worker.cleanup", None)
    s.call(method, config, None)
    _exchange(s, incoming, outgoing)


def run(Scenario):
    # Advertise supported framing only, never provision a private channel.
    flags = {"STREAMING_WORKER_INTERFACE_OUTCOMES": "1", "STREAMING_DEFERRED_RPC": "1",
             "STREAMING_SCOPED_CALLS": "1"}
    keys = [*flags, "STREAMING_WORKER_COMPLETION"]
    previous = {key: os.environ.pop(key) for key in keys if key in os.environ}
    try:
        os.environ.update(flags)
        _caller(Scenario)
        for method in ("provider.serve", "provider.serve_raw", "layer.serve", "layer.serve_raw",
                       "layer.serve_method", "observer.serve"):
            _serve(Scenario, method)
        _serve(Scenario, "layer.serve_method", multiple=True)
    finally:
        for key in keys:
            os.environ.pop(key, None)
        os.environ.update(previous)
