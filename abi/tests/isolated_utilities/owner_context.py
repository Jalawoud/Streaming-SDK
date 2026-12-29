"""Check operation-local cancellation while the owner calls a signed provider."""
import json
import time

from graph import MATH, denied_deferred
from streaming_sdk import SDKError
from transport import check, encode


def unavailable(sdk, method, data=b""):
    try:
        sdk.service(method, data)
    except SDKError:
        return
    raise AssertionError(f"unexpected service {method}")


def operation(sdk, directory, channel, prefix):
    request = dict(interface=dict(id=MATH["id"], major=1, min_minor=1), operation="inc")
    seen = []
    denied = []

    def call(name, fields):
        return channel.call_json(prefix + name, fields)

    def peer(name, data):
        phase = name.removeprefix("operation.score.")
        cancelled = json.loads(sdk.service("operation.cancelled"))
        unavailable(sdk, "operation.cancelled", b"x")
        unavailable(sdk, "cancelled")
        if phase == "open":
            assert json.loads(data)["session"] == "approved"
            assert sdk.service("worker.cancelled") == b"false"
            # Even a live operation factory has no delayed worker authority.
            denied.extend(denied_deferred(call, request))
        elif phase == "owner":
            assert data == b"518"
            reply = call("call", dict(request, input=int(data)))
            assert reply == {"Ok": 519}
            seen.append((phase, cancelled))
            header = dict(result="deliver", decision=dict(disposition="Fulfilled"))
            return encode(header) + b"\n" + encode(reply["Ok"])
        else:
            assert phase == "close" and data == b""
        seen.append((phase, cancelled))
        return b""

    unavailable(sdk, "operation.cancelled")
    config = dict(kind="host", database=str(directory / "operations.sqlite"))
    with sdk.open("managers", config, peer) as owner:
        definition = dict(id="score", title="Score", framed=True, plugins=[])
        assert owner.call_json("operation.register", definition) is None
        assert owner.call_json("operation.open", dict(id="score", session="approved", owner_factory=True)) is None
        assert owner.call("operation.call", b"518") == b"\x01519"
        assert check(owner, "operation.close") is None
    limit = time.monotonic() + 5
    while len(seen) < 3 and time.monotonic() < limit:
        time.sleep(.01)
    assert seen == [("open", False), ("owner", False), ("close", True)], seen
    assert len(denied) == 4
    unavailable(sdk, "operation.cancelled")
    return dict(cancellation=seen, denied=[prefix + name for name in denied], immediate=519)
