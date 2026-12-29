"""Exercise trusted extension lifecycle and selected, bounded worker transformations."""
from contextlib import contextmanager
import json
from struct import pack
import sys
import tempfile

from extension_cases import BEGIN, STREAM
from transport import check, denied, encode, mailbox

METADATA = dict(width=2, height=2, sequence=7, timestamp_ns=22)
FRAME = dict(Cpu=dict(METADATA, format="Rgba8", color=None, planes=[dict(offset=0, stride=8)]))
PIXELS = bytes(range(16))
UNIT = (b'{"Output":{"sequence":7,"timestamp_ns":22,"keyframe":true,'
        b'"after_reference_invalidation":false,"pyrowave":null}}\n\0\0\1\x65\x80')
BATCH = pack("<I", len(UNIT)) + UNIT


def capture(fixture):
    if sys.platform == "linux":
        # Exercise owner-side handle lifetime with a test file. No GPU claim.
        fixture.write(PIXELS)
        fixture.flush()
        plane = dict(fd=fixture.fileno(), pitch=8, offset=0)
        return encode(dict(DmaBuf=dict(METADATA, fourcc=875713112, modifier=0,
                                      color="Srgb", planes=[plane]))) + b"\n"
    return encode(FRAME) + b"\n" + PIXELS


@contextmanager
def callback(spawn, records):
    with spawn("E") as pipe, tempfile.TemporaryFile() as plane:
        def handle(method, data):
            if method == "extensions.acquire":
                assert data in (b"poll", b"next")
                return b"" if data == b"poll" else capture(plane)
            if method == "extensions.encode":
                header, body = data.split(b"\n", 1)
                assert json.loads(header) == FRAME and body == PIXELS[:-1] + b"\xff"
                return BATCH
            if method in ("extensions.capture/filter", "extensions.deliver"):
                header = json.loads(data.split(b"\n", 1)[0])
                details, = header.values()
                metadata = {key: details[key] for key in METADATA}
                assert metadata == METADATA
                if method == "extensions.deliver":
                    assert records["captured"] == [7]
                    records["delivered"].append(metadata["sequence"])
                    return b""
                # Only a projection of synthetic metadata reaches the consumer.
                # Never send a plane, descriptor, resource name or callback view.
                data = encode(metadata)
            assert method.startswith("extensions.")
            name = method.removeprefix("extensions.")
            pipe.send(dict(method=name, payload=list(data)))
            answer = bytes(pipe.frame())
            if name == "capture/filter":
                assert json.loads(answer) == dict(observed=7)
                records["captured"].append(7)
                return b""
            return answer

        yield handle
        pipe.send(dict(finish=True))
        records["scopes"] = pipe.frame()


def lifecycle(sdk, callback):
    config = dict(monitor=True, application_hooks=["launch"],
                  input_hooks=[dict(name="mapping", scoped=True)])
    with sdk.open("extensions", config, callback) as ext:
        denied(ext, "application", ["starting"], "no active generation")
        assert ext.call_json("begin", dict(stream=STREAM, remaining_ms=3000)) == BEGIN
        assert check(ext, "activate") is None and check(ext, "connected") is None
        assert ext.call_json("application", ["starting", "running"]) is None
        running = dict(revision=5, active=dict(stream=STREAM, phase="connected"),
                       paused=None, application="running")
        assert check(ext, "monitor") == running
        mapped = ext.call_json("input", dict(Key=dict(usage=5, pressed=True)))
        assert mapped == dict(Key=dict(usage=6, pressed=True))
        pulse = [dict(pad=2, effect=dict(Rumble=dict(low=80, high=126)))]
        reduced = ext.call_json("feedback", pulse)
        assert reduced == [dict(pad=2, effect=dict(Rumble=dict(low=40, high=63)))]
        assert check(ext, "pause") is None
        assert check(ext, "monitor") == dict(running, revision=6, active=None, paused=STREAM)
        resume = dict(STREAM, resuming=True, generation=2)
        denied(ext, "begin", dict(stream=dict(resume, session_id=9), remaining_ms=3000),
               "resume the retained session or release it first")
        assert ext.call_json("begin", dict(stream=resume, remaining_ms=3000)) == BEGIN
        assert check(ext, "activate") is None and check(ext, "connected") is None
        assert ext.call_json("application", ["running", "exited"]) is None
        assert check(ext, "monitor") == dict(running, revision=10, application="exited",
                                              active=dict(stream=resume, phase="connected"))
        assert check(ext, "finish") is None
        assert check(ext, "monitor") == dict(revision=11, active=None, paused=None, application=None)
        return mapped, reduced


def media(sdk, callback):
    config = dict(media_hooks=[dict(name="filter", scoped=True)])
    with sdk.open("extensions", config, callback) as ext:
        assert ext.call_json("begin", dict(stream=STREAM, remaining_ms=3000)) == BEGIN
        assert check(ext, "capture", b"poll") is False
        assert check(ext, "capture", b"next") is True
        prefix = pack("<Q", 7)
        audio = ext.call("audio", prefix + b"\xf8\xff\xfe")
        assert audio == prefix + b"\xf8\0\xfe"
        coded = ext.call("encoder", encode(FRAME) + b"\n" + PIXELS)
        assert coded == BATCH[:-1] + b"\x81"
        assert check(ext, "finish") is None
        return audio.hex(), coded[-5:].hex()


def extensions(sdk, spawn):
    records = dict(captured=[], delivered=[])
    with mailbox(lambda: callback(spawn, records)) as peer:
        events = lifecycle(sdk, peer)
        transformed = media(sdk, peer)
    assert records["captured"] == records["delivered"] == [7]
    stages = ["audio", "encoder", "capture"]
    expected = [
        ["input.open/mapping", 1], ["application.open/launch", 1],
        ["input.close/mapping", 1], ["input.open/mapping", 2],
        ["application.close/launch", 1], ["input.close/mapping", 2],
        *[[name + ".open/filter", 1] for name in stages],
        *[[name + ".close/filter", 1] for name in reversed(stages)],
    ]
    assert records["scopes"] == expected, records
    return dict(events=events, media=transformed, **records)
