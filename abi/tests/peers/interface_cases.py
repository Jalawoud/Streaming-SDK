"""Authorization, scoped forwarding and metadata notifications across bindings."""
import json
from struct import pack

from worker_stdio_cases import raw_refusal


def _text(value):
    return json.dumps(value, separators=(",", ":"), ensure_ascii=False)


def _ok(value):
    return {"result": {"Ok": value}, "decision": {"disposition": "Fulfilled"}}


def _receive(s, value):
    # The worker framing reader checks one byte for EOF before reading the rest.
    data = _text(value).encode()
    header = pack(">I", len(data))
    s.peer("worker.read", b"1", header[:1])
    s.peer("worker.read", b"3", header[1:])
    s.peer("worker.read", str(len(data)).encode(), data)


def _send(s, value):
    data = _text(value).encode()
    s.peer("worker.write", pack(">I", len(data)))
    s.peer("worker.write", data)
    s.peer("worker.flush")


def _connect(Scenario, descriptor, layer=False):
    interface = dict(id=descriptor["id"], major=1, min_minor=0)
    config = dict(transport=dict(interface=interface, layer=layer, scoped=layer))
    s = Scenario("interfaces", config)
    protocol = "streaming.interface-layer.v4" if layer else "streaming.interfaces.v3"
    _receive(s, dict(protocol=protocol, descriptor=descriptor))
    s.call("worker.descriptor", result=descriptor)
    return s


def run(Scenario):
    descriptor = dict(id="org.example.labels", major=1, minor=2, operations=["lookup"])
    caller = {"caller": "org.example.viewer"}
    token = list(range(16))
    label = "  夜景\0🌙\t"
    s = Scenario("interfaces")
    s.call("scope.current", result=None)
    s.error("scope.run", token[:-1])
    binary = b"\0\xff\x80\n\0"
    s.peer("scope.run", None, binary)
    s.call("scope.run", token, binary)
    s.call("scope.current", result=None)

    # A denied operation must never reach the provider. The next granted call
    # reuses the same endpoint, with identity supplied only by the host peer.
    route = dict(descriptor=descriptor, operation="lookup")
    request = dict(route, input={"title": label})
    s.peer("worker.authorize", request, None)
    s.error("provider.dispatch", request, 2, b"plugin interface: Denied")
    s.peer("worker.authorize", request, caller)
    s.peer("provider.call", dict(caller, operation="lookup", input=request["input"]), _ok(label))
    s.call("provider.dispatch", request, {"Ok": _ok(_text(label))})

    exact = dict(route, input=" [ 1,  2 ] ")
    s.peer("worker.authorize", dict(exact, raw=True), caller)
    s.peer("provider.call", dict(caller, operation="lookup", input=[1, 2]), _ok(3))
    s.call("provider.dispatch_exact", exact, _ok("3"))
    s.run(subset=True)

    # Check the scoped frame bytes and ensure the continuation keeps the same
    # caller and correlation ID while the layer changes the input.
    s = _connect(Scenario, descriptor, layer=True)
    scoped = dict(caller, id=token)
    raw = dict(operation="lookup", input=label)
    s.peer("worker.authorize", dict(route, input=label, raw=True), scoped)
    _send(s, dict(id=token, request=dict(caller, operation="lookup", payload=label)))
    changed = "雪\0" + label
    _receive(s, {"Forward": changed})
    response = {"Ok": _ok("  non-JSON\n" + changed)}
    s.peer("worker.forward", dict(route, **scoped, input=changed, raw=True), response)
    _send(s, response["Ok"]["result"])
    _receive(s, "Relay")
    s.call("worker.exchange_raw", raw, response)
    s.run(subset=True)

    # A negative domain result is valid raw data. The same channel remains
    # available for the next operation and preserves both dispositions.
    s = _connect(Scenario, descriptor)
    for value, response in (("missing", raw_refusal()), ("found", _ok("true"))):
        s.peer("worker.authorize", dict(route, input=value, raw=True), caller)
        _send(s, dict(caller, operation="lookup", payload=value))
        _receive(s, response)
        s.call("worker.exchange_raw", dict(operation="lookup", input=value), {"Ok": response})
    s.run(subset=True)

    s = _connect(Scenario, descriptor)
    s.error("worker.exchange", dict(operation="missing", input=1),
            diagnostic=b"plugin interface: UnknownOperation")
    s.peer("worker.authorize", request, caller)
    _send(s, dict(caller, operation="lookup", payload=_text(request["input"])))
    _receive(s, _ok("false"))
    s.call("worker.exchange", dict(operation="lookup", input=request["input"]), {"Ok": _ok("false")})
    # The host must retire a channel after EOF instead of reissuing the call.
    following = dict(operation="lookup", input=None)
    s.peer("worker.authorize", dict(route, input=None), caller)
    _send(s, dict(caller, operation="lookup", payload="null"))
    s.peer("worker.read", b"1", b"")
    s.error("worker.exchange", following, 2)
    s.error("worker.exchange", following, 2, b"discard the failed worker channel")
    s.run(subset=True)

    descriptor = dict(id="streaming.virtual-screen.capture-observer", major=1,
                      minor=0, operations=["observe"])
    s = _connect(Scenario, descriptor)
    before = dict(attempt=7, source=dict(card=0, connector=1), event=dict(stage="before"))
    after = dict(before, event=dict(stage="after", result=dict(status="no_frame")))
    core = {"caller": "vibeshine-core"}
    route = dict(descriptor=descriptor, operation="observe")
    s.peer("worker.authorize", dict(route, input=before), caller)
    s.error("observer.exchange", before, 2, b"plugin interface: Denied")
    # A failed acknowledgement cannot be reported as fulfilled. Keep the
    # original error for diagnosis, then accept a later independent attempt.
    earlier = dict(before, attempt=6)
    s.peer("worker.authorize", dict(route, input=earlier), core)
    _send(s, dict(core, operation="observe", payload=_text(earlier)))
    _receive(s, _ok(_text("Busy")))
    s.call("observer.exchange_reported", earlier,
           dict(result={"Err": "Busy"}, decision={"disposition": "Fulfilled"},
                violation="The disposition contradicts the observed operation result"))
    for observation in [before, after]:
        s.peer("worker.authorize", dict(route, input=observation), core)
        _send(s, dict(core, operation="observe", payload=_text(observation)))
        _receive(s, _ok("null"))
        if observation is before:
            s.call("observer.exchange", before, {"Ok": None})
        else:
            s.call("observer.exchange_reported", after, dict(_ok(None), violation=None))
    s.run(subset=True)
