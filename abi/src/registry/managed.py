"""Exercise a host-owned software encoder and session through the C ABI."""

from contextlib import ExitStack
import json
from pathlib import Path
import socket
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "bindings/python"))
from streaming_sdk import SDK, SDKError


def rejected(operation, code):
    try:
        operation()
    except SDKError as error:
        assert error.code == code, error
    else:
        raise AssertionError("unexpected authority")


def read(endpoint, method):
    return json.loads(endpoint.call(method))


def encode(registry):
    picture = {"Cpu": {
        "width": 640, "height": 480, "format": "Bgra8", "sequence": 51,
        "timestamp_ns": 1000, "planes": [{"offset": 0, "stride": 640 * 4}],
    }}
    frame = json.dumps(picture).encode() + b"\n" + b"\x20\x40\x80\xff" * (640 * 480)
    output = registry.call("encode", frame)
    deadline = time.monotonic() + 5
    while not output:
        if time.monotonic() >= deadline:
            raise TimeoutError("H.264 frame did not arrive")
        time.sleep(0.001)
        output = registry.call("poll")
    assert int.from_bytes(output[:8], "little") == len(output) - 8
    header, payload = output[8:].split(b"\n", 1)
    unit = json.loads(header)["Output"]
    assert unit["sequence"] == 51 and unit["keyframe"] and payload


def governed(sdk, configuration, request, refuse):
    """The local test codec passes a single plaintext RTSP envelope through."""
    receive = bytearray()
    target = None
    verdict = None
    errors = []

    def prepare(message):
        nonlocal target, verdict
        if target is None:
            target = message["admission"]["serial"]
            rejected(lambda: registry.call_json("start", request), 2)
            return {"op": "begin", "stage": "encoder"}
        assert message["result"] is True and verdict is None
        assert registry.call_json("start", request) == target
        rejected(lambda: registry.call("activate"), 1)
        verdict = registry.call_json("assess_target", {
            "condition": {"reason": "ENCODER_NO_VIABLE_BACKEND"},
            "evidence": {"fallbacks": {"complete": refuse, "candidates": []}},
        })
        if refuse:
            assert verdict["decision"] == "Reject"
            rejected(lambda: registry.call("poll"), 2)
        else:
            assert verdict["decision"] == "NeedsEvidence"
        # Even a proposed success cannot override a refusal from the SDK.
        return {"op": "reply"}

    def trusted(method, data):
        try:
            if method == "admission.grants":
                return json.dumps({"bind": "127.0.0.1:0", "peers": ["127.0.0.1"],
                                   "purpose": "preview"}).encode()
            if method == "admission.begin":
                return b""
            if method == "admission.open":
                receive.extend(data)
                return bytes(receive) if receive.endswith(b"\r\n\r\n") else b""
            if method == "admission.prepare":
                return json.dumps(prepare(json.loads(data))).encode()
            if method == "admission.seal":
                return data
            raise AssertionError(method)
        except Exception as error:
            errors.append(error)
            raise

    with ExitStack() as stack:
        own = stack.enter_context
        source = own(sdk.open("admission", {"plugin": "preview", "session": True}, trusted))
        with source.share("exchange") as attempt, source.share("active_session") as active:
            registry = own(sdk.open("registry", configuration, services=[attempt, active]))
        bound = read(source, "exchange.listen")
        assert bound["status"] == "listening", bound
        host, port = bound["local"].rsplit(":", 1)
        assert host == "127.0.0.1"
        with socket.create_connection((host, int(port)), timeout=5) as client:
            client.sendall(b"PLAY * RTSP/1.0\r\nCSeq: 7\r\n\r\n")
            client.shutdown(socket.SHUT_WR)
            result = read(source, "exchange.serve")
            if errors:
                raise errors[0]
            with client.makefile("rb") as response:
                wire = response.read()
        assert read(registry, "enforcement") is None
        if refuse:
            assert result["status"] == "denied" and result["audit_id"] == verdict["audit_id"]
            assert f'X-Vibeshine-Audit-ID: {result["audit_id"]}\r\n'.encode() in wire
            rejected(lambda: registry.call("activate"), 1)
        else:
            assert result["status"] == "served" and wire.startswith(b"RTSP/1.0 200 OK")
            assert read(registry, "activate") == read(source, "target")["serial"]
        assert any(e["target"] == target and e["audit_id"] == verdict["audit_id"]
                   for e in read(registry, "audit"))


def main():
    sdk = SDK(sys.argv[1])
    events = []

    def trusted(method, data):
        assert method in ("admission.audit", "admission.enforce")
        events.append((method, json.loads(data)))
        return b""

    configuration = {
        "admission": "shared",
        "codecs": [{"provider": "ffmpeg", "backends": ["software"]}],
    }
    rejected(lambda: sdk.open("registry", configuration), 1)
    with sdk.open("encoder", {"provider": "ffmpeg"}) as encoder:
        config = encoder.call_json("config", {
            "codec": "H264", "width": 320, "height": 240,
            "frame_rate": {"numerator": 60, "denominator": 1},
            "bitrate_bps": 4_000_000, "input": {"Cpu": "Bgra8"},
        })
    request = {"config": config, "selection": {"Require": "ffmpeg/software"}}
    with ExitStack() as stack:
        own = stack.enter_context
        source = own(sdk.open("admission", {"publish_audit": True}, trusted))
        with source.share("admission_host") as host:
            session = own(sdk.open("admission", {"session": True}, services=[host]))
        with session.share("session") as gate:
            observer = own(sdk.open("admission", services=[gate]))
        with source.share("request") as admission, session.share("active_session") as active:
            rejected(lambda: sdk.open("registry", configuration, services=[active]), 1)
            services = [admission, active]
            registry = own(sdk.open("registry", configuration, services=services))
            second = own(sdk.open("registry", configuration, services=services))

        # All service handles are now closed. Both registries still compete
        # for the same one-shot request and session.
        request_id = read(source, "target")["serial"]
        session_id = read(session, "target")["serial"]
        assert registry.call_json("start", request) == request_id
        rejected(lambda: second.call_json("start", request), 1)
        rejected(lambda: registry.call_json("activate", session_id), 1)
        assert read(registry, "activate") == session_id
        assert read(registry, "selected") == "ffmpeg/software"
        encode(registry)

        advisory = registry.call_json("assess_target", {
            "condition": {"reason": "ENCODER_NO_VIABLE_BACKEND"},
            "evidence": {"fallbacks": {"complete": False, "candidates": []}},
        })
        assert advisory["decision"] == "NeedsEvidence"
        assert read(session, "audit")[-1]["audit_id"] == advisory["audit_id"]
        assert read(registry, "enforcement") is None
        withdrawal = read(observer, "withdraw")
        assert withdrawal["decision"] == "terminate"
        assert read(session, "settle")["audit_id"] == withdrawal["audit_id"]
        action = read(registry, "enforcement")
        assert action["audit_id"] == withdrawal["audit_id"]
        assert action["target"] == session_id and action["delivered"]
        assert [name for name, _ in events[-2:]] == ["admission.audit", "admission.enforce"]
        assert all(payload["audit_id"] == action["audit_id"] for _, payload in events[-2:])
        rejected(lambda: registry.call("poll"), 2)
        print("Managed H.264 encoder, one-shot admission, shared withdrawal and settlement verified")

    if "--loopback" in sys.argv:
        for refuse in (False, True):
            governed(sdk, configuration, request, refuse)
        print("Loopback RTSP encoder attempt, write confirmation and refusal receipt verified")


if __name__ == "__main__":
    main()
