"""Compare portable C pixel layouts, delivery receipts and a paired protocol extension."""
from functools import partial
from hashlib import sha256
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys

from build import ABI, HERE, WINDOWS, cargo, link_worker

sys.path[:0] = [str(ABI / "bindings" / "python"), str(ABI / "tests" / "peers")]
from session_cases import STREAM
from streaming_sdk import SDK
from transport import connected, direct, isolated

RAW = dict(interface="streaming.worker", major=1, operation="media.raw_video")
SAMPLES = [
    ("Rgba8", 36), ("Bgra8", 36), ("Rgb10a2", 36), ("Bgr10a2", 36),
    ("Rgba16Float", 72), ("Nv12", 17), ("P010", 34), ("I420", 17),
    ("I444", 27), ("I420P10", 34), ("I444P10", 54),
]


def build(target):
    target.mkdir(exist_ok=True, parents=True)
    portable = ABI.parent / "host" / "portable"
    libs = cargo(portable / "session", "media-worker", target)
    obj = target / "media-samples.o"
    c = HERE / "media_samples.c"
    include = portable / "include"
    if WINDOWS and not os.environ.get("CARGO_BUILD_TARGET", "").endswith("-gnu"):
        command = ["cl.exe", "/nologo", "/std:c11", "/c", "/MT", "/I", include, c, "/Fo" + str(obj)]
    else:
        command = ["gcc.exe" if WINDOWS else "cc", "-std=c11", "-Wall", "-Wextra", "-Werror",
                   "-I", include, "-c", c, "-o", obj]
    subprocess.run(command, check=True)
    image = target / ("sample-worker.exe" if WINDOWS else "sample-worker")
    crates = ["streaming_portable", "streaming_portable_session", "streaming_host_sdk", "serde_json"]
    link_worker(target, HERE / "media_samples.rs", image, libs, crates, [obj])
    return image


def portable(open_worker):
    with open_worker("V") as worker:
        result = worker.frame()
    assert result == {
        "values": [1, 1 << 20, *range(10), *range(5), 1, 2, 3, 4],
        "messages": [
            "Success", "Invalid argument", "Incompatible plugin ABI", "Plugin unavailable",
            "Operation unsupported", "Operation failed", "Provider response violated the SDK contract",
            "Plugin is busy", "Transfer exceeds the size limit", "Operation denied", "Unknown SDK status",
        ],
    }, result
    return result


def observe(open_worker, role):
    receipts = []
    with open_worker(role) as worker:
        worker.send(dict(version=1, source="raw_video", stream=STREAM))
        hello = b"streaming.media-copy.v1\n"
        assert worker.read(len(hello)) == hello
        for seq, (name, size) in enumerate(SAMPLES + [("Nv12", 17)] * 3, start=1):
            layout = dict(Cpu=dict(width=3, height=3, format=name))
            sample = dict(sequence=seq, timestamp_ns=100 + seq, layout=layout)
            worker.send(dict(sample=sample, size=size))
            worker.write(bytes((seq * 17 + n) % 256 for n in range(size)))
            ack = worker.read(9)
            assert ack[:8] == seq.to_bytes(8, "little")
            receipts.append(ack[8])
    assert receipts == [1] * 11 + [2, 3, 4], receipts
    return dict(layouts=SAMPLES, receipts=receipts)


def extension(sdk, open_worker):
    descriptor = dict(id="streaming.client-protocol", major=2, minor=0, operations=(
        "describe validate interpret event segment action discovery page menu plan stream artwork"
    ).split())
    with open_worker("X") as worker, connected(sdk, worker, descriptor, "builtin:moonlight") as pair:
        endpoint, _ = pair

        def exchange(method, value):
            answer = endpoint.call_json("worker.exchange", dict(operation=method, input=value))["Ok"]
            assert answer["decision"] == {"disposition": "Fulfilled"}
            return json.loads(answer["result"]["Ok"])

        route, = exchange("describe", None)["routes"]
        assert route == dict(source=dict(get="/samples/ready"), operation="sample.status",
                             scope="paired", max_body=0, target="handler"), route
        replies = []
        for active in (False, True):
            action = dict(operation="sample.status", fields={}, parameters={}, device_handle="test",
                          attributes={}, settings={}, connected=active, control=False, channels=[],
                          negotiated={}, shortcuts=[], body=[], size=0, numbers={}, connection=None,
                          tuning=None, catalog=None, transfer=None)
            replies.append(exchange("action", action))
        assert replies == [{"reply": "idle"}, {"reply": "playing"}]
        return replies


def main():
    if not __debug__:
        raise RuntimeError("requires Python assertions")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target-dir", type=Path, required=True)
    parser.add_argument("--owner", type=Path)
    args = parser.parse_args()
    target = args.target_dir.resolve()
    image = build(target)
    if args.owner:
        owner = args.owner.resolve()
    else:
        files = cargo(ABI, "host-managers", target)["streaming_abi"]
        owner, = [path for path in files if path.suffix == (".dll" if WINDOWS else ".so")]
    digest = sha256(image.read_bytes()).hexdigest()
    print("sample", sys.platform, "worker_sha256=" + digest,
          "owner_sha256=" + sha256(owner.read_bytes()).hexdigest(), flush=True)
    sdk = SDK(owner)
    control, user = partial(direct, image), partial(isolated, sdk, image)
    values = portable(control)
    assert portable(user) == values
    print("portable trusted and user equal", json.dumps(values, separators=(",", ":")), flush=True)
    reference = dict(media=observe(control, "T"), client=extension(sdk, control))
    print("trusted samples ok", json.dumps(reference, separators=(",", ":")), flush=True)
    with user("M") as worker:
        assert worker.frame() == {"denied": RAW["operation"]}
    print("user samples denied missing media.raw_video", flush=True)
    actual = dict(media=observe(partial(user, grants=(RAW,)), "M"), client=extension(sdk, user))
    assert actual == reference
    assert sha256(image.read_bytes()).hexdigest() == digest
    print("user samples equal", json.dumps(actual, separators=(",", ":")), flush=True)


if __name__ == "__main__":
    main()
