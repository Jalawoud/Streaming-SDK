"""Confirm the Linux media routes fail closed on a Windows host ABI."""
import argparse
import hashlib
import json
from pathlib import Path
import sys

from build import ABI
sys.path.insert(0, str(ABI / "bindings" / "python"))
from streaming_sdk import SDK, SDKError

RAW_ENCODER = ("descriptor", "enumerate", "probe", "handoff", "open", "submit",
               "control", "poll", "output_due", "drain", "shutdown", "cleanup")
RAW_MEDIA = {
    "sandbox": ["encoder." + name for name in RAW_ENCODER] + ["processor.process"],
    "broker": ["processor.review", "processor.open", "processor.process", "processor.close"],
}


def rejected(sdk):
    if sys.platform != "win32" or not __debug__:
        raise RuntimeError("requires native Windows Python with assertions")
    for field in ("encoder_channel", "processor"):
        try:
            with sdk.open("sandbox", {"resources": {field: {"timeout_ms": 5000}}}):
                raise AssertionError(field + " should not be selectable on Windows")
        except SDKError as error:
            assert error.code == 1 and "unknown field" in str(error) and field in str(error), error
    denied = []
    for domain, methods in RAW_MEDIA.items():
        with sdk.open(domain, {}) as endpoint:
            for name in methods:
                try:
                    endpoint.call(name)
                except SDKError as error:
                    assert error.code == 3 and str(error) == "unsupported operation", (name, error)
                    denied.append(domain + "/" + name)
                else:
                    raise AssertionError(name + " should be Linux-only")
            if domain == "broker":
                # The distinct signed CPU route must exist, even without a
                # selected package. Its success path is the signed case.
                try:
                    endpoint.call("encoder.enumerate")
                except SDKError as error:
                    assert error.code == 1 and str(error) == "no signed encoder selected", error
                else:
                    raise AssertionError("encoder not selected")
    assert len(denied) == 17
    return dict(unsupported=denied, rejected_resources=["encoder_channel", "processor"],
                signed_encoder="selection required")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--owner", type=Path, required=True)
    owner = parser.parse_args().owner.resolve()
    result = rejected(SDK(owner))
    print("Windows media controls owner_sha256=" + hashlib.sha256(owner.read_bytes()).hexdigest())
    print("Windows raw media unsupported", json.dumps(result, separators=(",", ":")))
