"""Inspect all v3 forward, relay and replacement paths with one authorized caller."""
from session_cases import ok
from transport import connected, denied

DESCRIPTOR = dict(id="example.scale", major=1, minor=0, operations=["apply"])
CALLER = "example.caller"


def _exercise(sdk, pipe, raw):
    forwarded = []

    def sample(n):
        return f"step:{n}\0語" if raw else n

    def reply(n):
        return sample(n) if raw else f" {n} "

    def forward(request):
        n = (7, 10)[len(forwarded)]
        expected = dict(caller=CALLER, descriptor=DESCRIPTOR, operation="apply", input=sample(n), id=None)
        if raw:
            expected["raw"] = True
        assert request == expected, request
        forwarded.append(n)
        return {"Ok": ok(reply(n + 1))}

    with connected(sdk, pipe, DESCRIPTOR, CALLER, raw=raw, forward=forward) as (channel, grants):
        method = "worker.exchange_raw" if raw else "worker.exchange"
        denied(channel, method, dict(operation="skip", input=sample(0)), "plugin interface: UnknownOperation")
        grants.clear()
        denied(channel, method, dict(operation="apply", input=sample(0)), "plugin interface: Denied")
        grants["caller"] = CALLER
        for n, result in [(0, 100), (7, 8), (9, 22)]:
            report = channel.call_json(method, dict(operation="apply", input=sample(n)))
            expected = reply(8) if n == 7 else str(sample(result))
            assert report == {"Ok": ok(expected)}, report
    assert forwarded == [7, 10]
    return forwarded


def layers(sdk, spawn):
    checks = {}
    for role, name in (("A", "layer.serve"), ("B", "layer.serve_method"),
                       ("F", "layer.serve_raw"), ("W", "layer.wrap")):
        with spawn(role) as pipe:
            checks[name] = _exercise(sdk, pipe, role == "F")
    # Only the host can bind caller and operation or transfer a frame.
    # The layer sees the downstream bytes. The decision stays with the caller.
    with spawn("V") as caller, spawn("W") as layer:
        hello = layer.frame()
        assert hello == dict(protocol="streaming.interface-layer.v3", descriptor=DESCRIPTOR)
        caller.send(hello)
        request = caller.frame()
        assert request == dict(caller=CALLER, operation="apply", payload="7")
        layer.send(request)
        assert layer.frame() == {"Forward": "7"}
        caller.send({"Forward": "7"})
        assert caller.frame() == {"Ok": " 8 "}
        layer.send({"Ok": " 8 "})
        assert layer.frame() == "Relay"
        caller.send("Relay")
        result = caller.frame()
        assert result == dict(value=" 8 ", audit=77), result
    # Cleanup order and a repeated typed forward are checked on the worker
    # before each successful process exit is accepted by the launcher.
    return dict(forwarded=checks, replies=[100, 8, 22], lifecycle=3, repeat_denied=True, relay=result)
