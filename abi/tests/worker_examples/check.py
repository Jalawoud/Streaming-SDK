"""Exercise trusted example processes through the C broker, without devices or an app."""
import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
from threading import Timer

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "bindings/python"))
from streaming_sdk import SDK

API = dict(id="example.virtual-display", major=1, min_minor=0)
DESCRIPTOR = dict(id=API["id"], major=1, minor=1, client_crate="example-display-client",
                  operations=["create", "resize", "release"])
FULFILLED = dict(disposition="Fulfilled")


def encode(value):
    return json.dumps(value).encode()


@contextmanager
def worker(executable, **flags):
    env = {k: v for k, v in os.environ.items() if not k.startswith("STREAMING_")}
    env.update(STREAMING_STRUCTURED_WARNINGS="1", **flags)
    with subprocess.Popen([executable], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, env=env) as child:
        # Bound blocking reads in both the broker and provider callbacks.
        timer = Timer(30, child.kill)
        timer.start()
        try:
            yield child
        finally:
            timer.cancel()
            timer.join()
            if child.poll() is None:
                child.kill()
            child.wait()


def finish(child, expected):
    child.stdin.close()
    status = child.wait(timeout=5)
    records = child.stderr.read().splitlines()
    assert status == expected, (status, records)
    return [json.loads(line) for line in records]


@contextmanager
def provider(sdk, executable, *, scoped, warnings):
    with worker(executable, STREAMING_SCOPED_CALLS=str(int(scoped))) as child:
        caller = "alice"

        def transport(method, data):
            if method == "worker.read":
                return child.stdout.read(int(data))
            if method == "worker.write":
                child.stdin.write(data)
                return b""
            if method == "worker.flush":
                child.stdin.flush()
                return b""
            request = json.loads(data)
            assert method == "worker.authorize" and request["raw"]
            assert request["descriptor"] == DESCRIPTOR and request["operation"] in DESCRIPTOR["operations"]
            grant = dict(caller=caller)
            if scoped:
                grant["id"] = list(secrets.token_bytes(16))
            return encode(grant)

        config = dict(transport=dict(interface=API, layer=False, scoped=scoped))
        with sdk.open("interfaces", config, transport) as endpoint:
            assert json.loads(endpoint.call("worker.descriptor")) == DESCRIPTOR

            def exchange(operation, payload, who="alice"):
                nonlocal caller
                caller = who
                result = endpoint.call_json("worker.exchange_raw", dict(operation=operation, input=payload))
                return result["Ok"]

            yield exchange
        records = finish(child, 0)
        assert len(records) == warnings and all(r["action"] == "FailOperation" for r in records), records


def consumer(sdk, executable, exchange, case):
    reported = case != "legacy"
    calls = []

    def dispatch(method, data):
        request = json.loads(data)
        if method == "broker.active":
            return b"true"
        if method == "broker.allows":
            allowed = ["create"] if case == "denied" else ["create", "release"]
            return encode(request == dict(resolve=API) or
                          request.get("invoke") == API and request["operation"] in allowed)
        assert request["interface"] == API and request["call"] is None
        if method == "broker.resolve":
            return encode(dict(Err="MissingProvider") if case == "missing" else dict(Ok=DESCRIPTOR))
        operation = request["operation"]
        calls.append((method, operation))
        if operation == "create":
            assert request["input"] == '{"width":1920,"height":1080}'
        if case == "unavailable":
            return encode(dict(Err="Unavailable"))
        if case == "missing-decision":
            return encode(dict(Ok=dict(result=dict(Ok="1"), decision={})))
        if case == "refused":
            warning = dict(operation="display.create", warning="Cannot create display", reason="At capacity",
                           outcome="No display created", action="FailOperation", audit_id=121)
            refusal = dict(disposition=dict(Changed="FailOperation"), explanation=warning)
            return encode(dict(Ok=dict(result=dict(Err="ProviderFailed"), decision=refusal)))
        result = exchange(operation, request["input"])
        assert result["decision"] == FULFILLED, result
        return encode(dict(Ok=result) if method == "broker.invoke_reported" else result["result"])

    expected = case in ("ok", "legacy", "denied")
    flags = dict(STREAMING_WORKER_COMPLETION="2", STREAMING_WORKER_INTERFACE_OUTCOMES=str(int(reported)))
    with worker(executable, **flags) as child, sdk.open("state", dict(channel="broker", governed=True), dispatch) as host:
        completion = None
        while completion is None:
            header = child.stdout.read(4)
            assert len(header) == 4, "missing consumer completion"
            length = int.from_bytes(header, "big")
            assert 0 < length < 65536
            event = json.loads(host.call("broker.dispatch", header + child.stdout.read(length)))
            child.stdin.write(bytes(event["reply"]))
            child.stdin.flush()
            completion = event["completion"]
        assert host.call_json("broker.check_completion", completion) == expected, completion
        notices = finish(child, int(not expected))

    create = "broker.invoke_reported" if reported else "broker.invoke"
    expected_calls = [] if case == "missing" else [(create, "create")]
    if case in ("ok", "legacy"):
        expected_calls.append(("broker.invoke", "release"))
    assert calls == expected_calls, (case, calls)
    if case == "denied":
        assert len(notices) == 1 and notices[0]["operation"] == "provider.cleanup"
        assert notices[0]["action"] == "Degrade"
        assert notices[0]["reason"] == "The host did not grant this plugin the requested operation"
    elif expected:
        assert not notices and completion["decision"] == FULFILLED
    else:
        warning = completion["decision"]["explanation"]
        assert warning["operation"] == ("display.resolve" if case == "missing" else "display.create")
        assert warning["action"] == "FailOperation" and notices[-1] == warning, (case, notices)
        if case == "refused":
            assert warning["audit_id"] == 121


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("library", "provider", "consumer"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    sdk = SDK(args.library.resolve(strict=True))
    with provider(sdk, args.provider.resolve(strict=True), scoped=True, warnings=0) as exchange:
        for case in ("ok", "legacy", "denied", "missing", "unavailable", "refused", "missing-decision", "ok"):
            consumer(sdk, args.consumer.resolve(strict=True), exchange, case)

    with provider(sdk, args.provider.resolve(strict=True), scoped=False, warnings=4) as exchange:
        def invoke(operation, payload, who="alice", expected="true", reason=None):
            reply = exchange(operation, payload, who)
            assert reply["result"] == (dict(Ok=expected) if expected is not None else dict(Err="ProviderFailed")), reply
            if reason:
                warning = reply["decision"]["explanation"]
                assert warning["reason"] == reason and warning["operation"] == "display." + operation
                assert warning["action"] == "FailOperation"
            else:
                assert reply["decision"] == FULFILLED

        mode = '{"width":1280,"height":720}'
        missing = "caller has no active display with that handle"
        invoke("create", mode, expected="1")
        invoke("release", "1", "bob", "false", missing)
        invoke("resize", '[1,{"width":0,"height":100}]', expected="false",
               reason="display width and height must both be positive")
        invoke("resize", f"[1,{mode}]")
        invoke("create", '{"height":12,"width":12,"width":10}', expected=None,
               reason="request payload does not match the operation's contract")
        invoke("release", "1")
        invoke("release", "1", expected="false", reason=missing)
        invoke("create", mode, expected="2")
    print("Display worker calls, decisions, grants, ownership and recovery passed.")


if __name__ == "__main__":
    main()
