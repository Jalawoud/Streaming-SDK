"""Qualify an unmodified SDK consumer in a trusted process and a User sandbox."""
import argparse
from functools import partial
import hashlib
import json
from pathlib import Path
import sys

from build import ABI, build
from constants import constants

sys.path[:0] = [str(ABI / "bindings" / "python"), str(ABI / "tests" / "peers")]
from session_cases import STREAM, ok
from streaming_sdk import SDK
from transport import connected, denied, direct, isolated
from graph import broker, packages
from extensions import extensions
from signed_case import signed
from layer_case import layers
from deferred_case import deferred

PLAN = dict(prefer_encoder=None, stick_deadzone=1024, rumble_percent=50, haptics_percent=None,
            invert_left_y=False, invert_right_y=None)


def local(sdk, spawn):
    descriptor = dict(id="sample.data", major=1, minor=2, operations=["read", "edit"])
    request = dict(caller="trusted", operation="read", device_handle="paired-display",
                   interface=dict(id="sample.data", major=1, min_minor=1),
                   body=[0, 128, 255], parameters=dict(id="seat-41"), fields=dict(theme="dark"))
    motion = dict(PointerMove=dict(dx=18, dy=-8))
    feedback = [dict(pad=1, effect=dict(Rumble=dict(low=14, high=80)))]
    with spawn("S") as pipe:
        pipe.send(dict(stream=STREAM, request=request, motion=motion, feedback=feedback))
        result = pipe.frame()
        assert result == dict(
            plan=ok(PLAN), motion=dict(PointerMove=dict(dx=9, dy=-4)),
            feedback=[dict(pad=1, effect=dict(Rumble=dict(low=7, high=40)))],
            event=ok(None), descriptor=descriptor, available=True, answer=ok("seat-41"),
            binary=ok(dict(content="binary", body=[255, 128, 0], etag="v2", status="ok")),
            dispatch=ok(True), run=ok(True),
            callbacks=["session.application", "session.prepare", "session.stream.install",
                       "session.input", "session.feedback", "session.event", "session.cleanup",
                       "session.application.cleanup", "available", "available", "invoke",
                       "available", "respond", "validate", "validate"],
        ), result
        return result


def exchange(channel, operation, value):
    response = channel.call_json("worker.exchange", dict(operation=operation, input=value))
    report = response["Ok"]
    assert report["decision"] == dict(disposition="Fulfilled")
    return json.loads(report["result"]["Ok"])


def publications(sdk, spawn):
    protocol = dict(id="streaming.client-protocol", major=2, minor=0, operations=(
        "describe validate interpret event segment action discovery page menu plan stream artwork"
    ).split())
    listener = dict(id="example.session", major=1, minor=0, operations=["prepare", "event"])
    results = []
    for role, descriptor, method, argument, expected in (
        ("P", protocol, "validate", {}, True),
        ("L", listener, "prepare", STREAM, PLAN),
    ):
        with spawn(role) as pipe, connected(sdk, pipe, descriptor, "builtin:moonlight") as (channel, _):
            value = exchange(channel, method, argument)
            assert value == expected
            results.append(value)
            if role == "L":
                assert exchange(channel, "event", dict(stream=STREAM, phase="ended")) is None
                results.append("ended")
                continue
            assert exchange(channel, "describe", None)["query"] == ["theme"]
            for offset, block in [(0, [0, 255]), (2, [129, 5])]:
                segment = dict(id=45, operation="sample", device_handle="demo",
                               offset=offset, bytes=block)
                assert exchange(channel, "segment", segment) == []
            action = dict(operation="sample", fields={}, parameters={}, device_handle="demo",
                          attributes={}, settings={}, connected=True, control=False, channels=[],
                          negotiated={}, shortcuts=[], body=[], size=4, numbers={}, connection=None,
                          tuning=None, catalog=None, transfer=dict(catalog=False, id=45, max_reply=64))
            response = exchange(channel, "action", action)
            assert response == {"reply": "00ff8105"}
            results.append(response)
    return results


def portable(sdk, spawn):
    with spawn("J") as pipe:
        pipe.send(STREAM)
        receipt = pipe.frame()
    assert receipt == {
        "trace": ["portable.prepare", "portable.event", "portable.observe",
                  "portable.invoke", "portable.invoke", "portable.close"],
        "rumble": 31, "audit": 42, "refusal": 43, "reply": [9, 0, 5],
    }, receipt
    return receipt


def plans(sdk, spawn):
    """Publish four session processing selectors on a private test connection."""
    expected = dict(
        audio_plan=dict(left_percent=74, right_percent=82),
        gamepad_plan=dict(slots=3, stick_deadzone=73, rumble_percent=50, haptics_percent=90),
        input_plan=dict(pointer_percent=66),
        launch_plan=dict(app_id=3, generation=4, keep_visible=True, disable_renderer_vsync=False),
    )
    descriptor = dict(id="example.controls", major=1, minor=0, operations=list(expected))
    with spawn("G") as pipe, connected(sdk, pipe, descriptor, "builtin:moonlight") as (channel, _):
        actual = {method: exchange(channel, method, STREAM) for method in expected}
        assert actual == expected
    return actual


def host_media(sdk, spawn):
    with spawn("M") as pipe:
        pipe.send(STREAM)
        result = pipe.frame()
        assert result == dict(
            order=["session.prepare", "session.opus/3/124", "session.video/3/124/1/0",
                   "session.raw/3/124/1/1/1/4/4", "opus", "session.audio/2", "session.encoder.input", "raw",
                   "session.encoder.submit", "video", "session.encoder.output", "session.event"],
            audio=[248, 0, 254], encoded=[1, 101, 129],
        ), result
    return result


def metadata(sdk, spawn):
    descriptor = dict(id="example.processing", major=1, minor=0,
                      operations=["capture", "encoded", "plan"])
    with spawn("Z") as pipe, connected(sdk, pipe, descriptor, "builtin:moonlight") as pair:
        channel, _ = pair
        timing = dict(sequence=23, timestamp_ns=11)
        frame = dict(width=STREAM["width"], height=STREAM["height"], **timing)
        capture = dict(stream=STREAM, attempt=8, status=dict(frame=frame))
        unit = dict(stream=STREAM, unit=dict(bytes=241, keyframe=True, **timing))
        assert exchange(channel, "capture", capture) is None
        assert exchange(channel, "plan", STREAM) is None
        assert exchange(channel, "encoded", unit) is None
        assert exchange(channel, "plan", dict(STREAM, generation=5)) is None
        assert exchange(channel, "plan", dict(STREAM, width=16)) is None
        plan = exchange(channel, "plan", STREAM)
        assert plan == dict(low_latency=None, intra_refresh=None,
                            region=dict(x=4, y=8, width=32, height=16, qp_delta=-3)), plan
        return plan


def observer(sdk, spawn):
    descriptor = dict(id="streaming.virtual-screen.capture-observer", major=1, minor=0,
                      operations=["observe"], client_crate="streaming-host-sdk")
    before = dict(attempt=7, source=dict(card=0, connector=1), event=dict(stage="before"))
    after = dict(before, event=dict(stage="after", result=dict(status="no_frame")))
    with spawn("O") as pipe, connected(sdk, pipe, descriptor, "example.client") as (channel, owner):
        denied(channel, "observer.exchange", before, "plugin interface: Denied")
        owner["caller"] = "vibeshine-core"
        first = channel.call_json("observer.exchange", before)
        second = channel.call_json("observer.exchange_reported", after)
        assert first == {"Ok": None} and second == dict(ok(None), violation=None)
        return first, second


def requests(sdk, spawn):
    with spawn("R") as pipe:
        pipe.send(STREAM)
        dispatch = pipe.frame()
        assert dispatch == dict(plan=34, request=75, typed={"Ok": ok("18")}, exact=ok("39")), dispatch
    descriptor = dict(id="example.raw", major=1, minor=0, operations=["label"])
    raw = " 前\0後\t\n"
    with spawn("U") as pipe, connected(sdk, pipe, descriptor, "builtin:hostapp", raw=True) as pair:
        channel, _ = pair
        reply = channel.call_json("worker.exchange_raw", dict(operation="label", input=raw))
        assert reply == {"Ok": ok("received:" + raw)}, reply
        return dispatch, reply


def rust_peer(sdk, spawn):
    # Owner authenticates the test caller and relays exactly one method. Each
    # endpoint runs in a separate process with only its own stdio transport.
    with spawn("Q") as client, spawn("T") as server:
        descriptor = dict(id="example.rust", major=1, minor=0, operations=["double"])
        hello = server.frame()
        assert hello == dict(protocol="streaming.interfaces.v3", descriptor=descriptor)
        client.send(hello)
        request = client.frame()
        expected = dict(caller="fixture.service", operation="double", payload="23")
        assert request == expected
        server.send(expected)
        reply = server.frame()
        assert reply == ok("46")
        client.send(reply)
        assert client.frame() == 46
        return reply


CASES = (local, publications, host_media, metadata, observer, requests, rust_peer,
         broker, packages, extensions, constants, portable)
if sys.platform == "linux":
    import encoder_case
    CASES += (encoder_case.encoder,)
CASES += (plans, layers, deferred, signed)


def main():
    if not __debug__:
        raise RuntimeError("qualification requires Python assertions")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target-dir", type=Path)
    parser.add_argument("--worker", type=Path)
    parser.add_argument("--owner", type=Path)
    parser.add_argument("--case", action="append", choices=[case.__name__ for case in CASES])
    parser.add_argument("--signed-role", choices=("observer", "encoder", "services"),
                        help="Run one part of the signed case independently")
    args = parser.parse_args()
    if args.signed_role:
        if args.case and args.case != ["signed"]:
            parser.error("--signed-role selects the signed case only")
        args.case = ["signed"]
    if args.target_dir is not None and args.worker is None:
        owner, image = build(args.target_dir, args.owner)
    elif args.owner and args.worker and args.target_dir is None:
        owner, image = args.owner.resolve(), args.worker.resolve()
    else:
        parser.error("use --target-dir DIR or --owner SDK --worker EXE")
    sha = hashlib.sha256(image.read_bytes()).hexdigest()
    print("fixture", sys.platform, "worker_sha256=" + sha,
          "owner_sha256=" + hashlib.sha256(owner.read_bytes()).hexdigest(), flush=True)
    sdk = SDK(owner)
    if sys.platform == "win32" and not args.case:
        from windows_media import rejected
        print("Windows raw media unsupported", json.dumps(rejected(sdk), separators=(",", ":")), flush=True)
    if not args.case:
        import observer_errors
        outcome = observer_errors.test(sdk, image)
        assert hashlib.sha256(image.read_bytes()).hexdigest() == sha
        print("observer denial replies", json.dumps(outcome, separators=(",", ":")), flush=True)
    for case in CASES:
        if args.case and case.__name__ not in args.case:
            continue
        if case is deferred:
            result = deferred(sdk, image)
            assert hashlib.sha256(image.read_bytes()).hexdigest() == sha
            print("isolated deferred", json.dumps(result, separators=(",", ":")), flush=True)
            continue
        if case is signed:
            result = signed(sdk, image, args.signed_role)
            assert hashlib.sha256(image.read_bytes()).hexdigest() == sha
            print("user signed", args.signed_role or "graph",
                  json.dumps(result, separators=(",", ":")), flush=True)
            continue
        control, user = partial(direct, image), partial(isolated, sdk, image)
        if sys.platform == "linux" and case is encoder_case.encoder:
            control = partial(encoder_case.trusted, sdk, image)
            user = partial(encoder_case.isolated, sdk, image)
        trusted = case(sdk, control)
        print("trusted", case.__name__, "ok", json.dumps(trusted, separators=(",", ":")), flush=True)
        sandboxed = case(sdk, user)
        assert trusted == sandboxed and hashlib.sha256(image.read_bytes()).hexdigest() == sha
        print("user", case.__name__, "equal", json.dumps(sandboxed, separators=(",", ":")), flush=True)


if __name__ == "__main__":
    main()
