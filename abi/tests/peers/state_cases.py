"""Storage, worker RPC and grant checks shared across language consumers."""
import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch


def _frame(value):
    body = json.dumps(value, separators=(",", ":")).encode()
    return len(body).to_bytes(4, "big") + body


def _records(Scenario, database):
    config = dict(channel="builtin", id="org.example.player", database=database)
    s = Scenario("state", config)
    # Neither change in a conditional batch may survive a failed precondition.
    previous = {"key": "layout/old"}
    current = {"key": "layout/new"}
    s.call("put", dict(previous, value=[0, 255]), None)
    changes = [{"Put": dict(current, value=[7])}, {"Delete": previous}]
    s.error("apply", dict(checks=[dict(previous, expected=None)], changes=changes),
            code=2, diagnostic=b"module state: Conflict")
    s.call("list", {"prefix": "layout/"}, ["layout/old"])
    s.call("get", previous, [0, 255])
    s.call("apply", dict(checks=[dict(previous, expected=[0, 255])], changes=changes), None)
    s.call("list", {"prefix": "layout/"}, ["layout/new"])
    s.call("delete", current, None)
    s.call("get", current, None)

    # An explicit JSON null is distinct from an absent record.
    counter = {"key": "views"}
    s.call("json.get", counter, {"present": False, "value": None})
    s.call("json.put", dict(counter, value=None), None)
    s.peer("json.transform", {"present": True, "value": None}, 1)
    s.call("json.update", counter, 1)

    # Rejected stale edits do not wake subscribers or run the foreign editor.
    s.call("config.bind", {"key": "screen"}, None)
    s.call("config.update", {"revision": 0, "value": 60}, {"revision": 1, "value": 60})
    s.call("config.changed", result=True)
    s.error("config.edit", {"revision": 0}, code=2, diagnostic=b"module state: Conflict")
    s.call("config.changed", result=False)
    s.peer("config.transform", 60, {"Ok": 90})
    s.call("config.edit", {"revision": 1, "reported": True}, {"revision": 2, "value": 90})
    s.call("config.snapshot", result={"revision": 2, "value": 90,
                                     "check": {"key": "screen", "expected": list(b"[2,90]")}})

    file = {"area": "temporary", "name": "capture/last"}
    s.call("files.write", dict(file, data=[0, 128]), None)
    s.call("files.remove", file, None)
    s.call("files.read", file, None)
    schema = {"title": "Playback",
              "fields": [{"kind": "boolean", "key": "enabled", "label": "Enabled", "default": True}],
              "components": [{"kind": "field", "key": "enabled"}]}
    s.call("settings.register", {"schema": schema, "peer_edits": "deny"}, None)
    s.call("settings.snapshot", result={"revision": 1, "values": {"enabled": True}})
    s.run(subset=True)

    for owner, present in [(config["id"], True), ("org.example.other", False)]:
        s = Scenario("state", dict(config, id=owner))
        s.call("json.get", counter, dict(present=present, value=1 if present else None))
        s.run(subset=True)


def _connection(Scenario):
    # The peer observes exact framed SDK requests. No real file or vault is opened.
    s = Scenario("state", {"channel": "connection"})

    def exchange(request, response):
        s.peer("connection.exchange", _frame(request), _frame(response))

    alias = {"name": "recording"}
    exchange({"ReadFile": dict(call=None, **alias)}, {"Err": "Unavailable"})
    s.error("alias.read", alias, code=2, diagnostic=b"module state: Unavailable")
    exchange({"WriteFile": dict(call=None, **alias, data=[0, 255])}, {"Ok": "Done"})
    s.call("alias.write", dict(alias, data=[0, 255]), None)
    exchange({"ReadFile": dict(call=None, **alias)}, {"Ok": {"Value": [0, 255]}})
    s.call("alias.read", alias, [0, 255])

    key = {"key": "sample"}
    exchange({"SecretGet": key}, {"Ok": {"Value": [7]}})
    s.call("secret.get", key, [7])
    change = dict(key, expected=[7], value=None)
    exchange({"SecretExchange": change}, {"Ok": "Done"})
    s.call("secret.exchange", change, None)

    target = dict(interface="example.player", major=1, key="volume")
    invoke = dict(interface=dict(id=target["interface"], major=1, min_minor=0),
                  operation="vibeshine.settings.set.volume")
    for edit, answer in [("revision", {"revision": 4}),
                         ({"set": {"revision": 4, "value": 70}}, "conflict"),
                         ("revision", {"revision": 5})]:
        payload = json.dumps(edit, separators=(",", ":"))
        exchange({"Invoke": dict(invoke, payload=payload)},
                 {"Ok": {"Invoked": {"Ok": json.dumps(answer)}}})
        s.call("settings.peer", dict(target, change=edit), answer)
    s.run(subset=True)


def _broker(Scenario, completion):
    s = Scenario("state", {"channel": "broker"})
    # Check authorization after every read, including after revocation.
    for granted in [True, False, True]:
        s.peer("broker.active", None, True)
        s.peer("broker.allows", {"worker": "state"}, granted)
        if granted:
            s.peer("broker.get", {"key": "views"}, {"Ok": [49]})
        reply = {"Ok": {"Value": [49]}} if granted else {"Err": "Unavailable"}
        s.call("broker.dispatch", _frame({"Get": {"key": "views"}}), _frame(reply))
    s.run(subset=True)

    s = Scenario("state", {"channel": "broker", "governed": True})
    request = _frame({"V2": {"Completed": completion}})
    s.peer("broker.active", None, True)
    s.call("broker.dispatch", request, {"reply": list(_frame({"Ok": "Done"})),
                                        "completion": completion})
    s.error("broker.check_completion", dict(completion, result=False),
            diagnostic=b"The disposition contradicts the observed operation result")
    s.call("broker.check_completion", completion, True)
    s.error("broker.dispatch", request, code=2, diagnostic=b"worker connection retired")
    s.run(subset=True)


def run(Scenario):
    with TemporaryDirectory(dir=Path.cwd()) as private:
        _records(Scenario, str(Path(private) / "player.sqlite"))
    _connection(Scenario)
    completion = {"result": True, "decision": {"disposition": "Fulfilled"}}
    _broker(Scenario, completion)
    # Disable host completion I/O. Only the isolated callback handles this job.
    with patch.dict(os.environ, VIBESHINE_WORKER_COMPLETION="0", VIBESHINE_WORKER_INTERFACE_OUTCOMES="0"):
        s = Scenario("state", {"channel": "stdio"})
        s.call("worker.supports_reported_invocation", result=False)
        s.run(subset=True)
        s = Scenario("state", {"channel": "worker"})
        s.peer("worker.run", b"job\0\xff", completion)
        s.call("worker.run", b"job\0\xff", completion)
        s.error("worker.run", b"again", code=2, diagnostic=b"worker callback already consumed")
        s.run(subset=True)
