"""Check typed observer denials and valid subsequent notifications."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import sys

from build import ABI
sys.path[:0] = [str(ABI / "bindings" / "python"), str(ABI / "tests" / "peers")]
from signed_encoder_cases import OBSERVE
from streaming_sdk import SDK, SDKError
from transport import check, direct, encode, isolated

TYPED = dict(observer_error_replies=True)


def missing_grant(sdk):
    config = dict(resources=TYPED)
    images = []

    def image(method, data):
        images.append(method)
        raise AssertionError("missing grant reached image callback")

    with sdk.open("sandbox", config, image) as sandbox:
        review = check(sandbox, "resources")
        assert review["operations"] == [OBSERVE]
        request = dict(owner="example.observer", scope=review["scope"], revision=1,
                       request=dict(required=[]), approved=[])
        assert sandbox.call_json("activate", request) is True
        try:
            sandbox.call("spawn")
        except SDKError as error:
            assert str(error) == "missing worker grant for observe", error
        else:
            raise AssertionError("missing observer grant should block launch")
        assert images == []


def observe(channel, typed):
    expected = dict(id="streaming.virtual-screen.capture-observer", major=1, minor=0,
                    client_crate="streaming-host-sdk", operations=["observe"])
    before = dict(attempt=7, source=dict(card=0, connector=1), event=dict(stage="before"))
    after = dict(before, event=dict(stage="after", result=dict(status="no_frame")))
    with channel as pipe:
        assert pipe.frame() == dict(protocol="streaming.interfaces.v3", descriptor=expected)

        def exchange(caller, event):
            pipe.send(dict(caller=caller, operation="observe", payload=encode(event).decode()))
            return pipe.frame()

        denied = exchange("example.client", before)
        decision = denied["decision"]
        assert decision["disposition"] == {"Changed": "FailOperation"}, denied
        assert decision["explanation"]["operation"] == "observe"
        assert decision["explanation"]["action"] == "FailOperation"
        expected_error = {"Ok": json.dumps("Denied")} if typed else {"Err": "ProviderFailed"}
        assert denied["result"] == expected_error, denied
        success = dict(result={"Ok": "null"}, decision=dict(disposition="Fulfilled"))
        assert exchange("vibeshine-core", before) == success
        assert exchange("vibeshine-core", after) == success
        return dict(denied=denied["result"], accepted=2)


def test(sdk, image):
    missing_grant(sdk)
    result = observe(direct(image, "O"), False)
    assert observe(isolated(sdk, image, "O", grants=(OBSERVE,)), False) == result
    typed = observe(isolated(sdk, image, "O", grants=(OBSERVE,), resources=TYPED), True)
    return dict(no_grant="before image", legacy=result, typed=typed)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("requires Python assertions")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worker", type=Path, required=True)
    parser.add_argument("--owner", type=Path, required=True)
    args = parser.parse_args()
    owner, worker = args.owner.resolve(), args.worker.resolve()
    digest = sha256(worker.read_bytes()).hexdigest()
    print("observer", sys.platform, "worker_sha256=" + digest,
          "owner_sha256=" + sha256(owner.read_bytes()).hexdigest(), flush=True)
    result = test(SDK(owner), worker)
    assert digest == sha256(worker.read_bytes()).hexdigest()
    print("observer denial replies", json.dumps(result, separators=(",", ":")))
