#!/usr/bin/env python3
"""Verify both data-stream-v1 contracts with a fileless default sandbox consumer."""
import argparse
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
CASES = [
    ("audio-output", dict(encoding="pcm_f32le", channels=12, rate=192000,
                          frame_bytes=48, speaker_mask=4095), 196608),
    ("audio-output", dict(encoding="pcm_f32le", channels=300, rate=768000,
                          frame_bytes=1200, layout="object-order"), 120000),
    ("data-output", dict(encoding="test/custom", attributes={"scale": [1, 7]}), 307456),
    ("data-output", dict(encoding="test/large-frame", frame_bytes=307456), 307456),
]


def build(slot, directory, prebuilt):
    name = f"core.{slot}.verify"
    (directory / f"{slot}.json").write_text(json.dumps(
        dict(id=name, contract=f"{slot}/1", name="Test verifier")), encoding="utf-8")
    suffix, flags = (".so", ["-shared", "-fPIC", "-Wl,-z,defs"])
    if os.name == "nt":
        suffix, flags = ".dll", ["-shared"]
    elif sys.platform == "darwin":
        suffix, flags = ".dylib", ["-dynamiclib"]
    target = directory / (name + suffix)
    if prebuilt:
        shutil.copy2(prebuilt / target.name, target)
        return
    cc = os.environ.get("CC", "gcc" if os.name == "nt" else "cc")
    subprocess.run([cc, "-std=c11", *flags, "-Wall", "-Wextra", "-Werror",
                    "-I" + str(ROOT / "client/include"), f'-DSLOT="{slot}"',
                    ROOT / "runtime/native/tests/verify_data.c", "-o", target], check=True)


def record(length, index):
    block = bytes((i * 37 + 29 + index * 17) % 256 for i in range(256))
    return struct.pack(">Q", length) + (block * (length // 256 + 1))[:length]


def exercise(player, root, env, isolated):
    lane = "sandbox" if isolated else "linked"
    marker = b"independent SDK User media worker, no additional grants"

    def run(slot, wire, error=None, ready=True):
        result = subprocess.run([player, "data-stream-v1", slot], cwd=root, env=env,
                                input=wire, capture_output=True, timeout=30)
        replies = [json.loads(line) for line in result.stdout.splitlines()]
        if error:
            assert result.returncode > 0 and error in result.stderr, result
            assert replies == ([{"ready": True}] if ready else []), result
        else:
            assert result.returncode == 0, result
            assert replies == [{"ready": True}, {"complete": True}], result
        if ready:
            worker = f"core.{slot}.verify: ".encode() + marker
            assert (worker in result.stderr) == isolated, result

    for slot, descriptor, length in CASES:
        header = json.dumps(descriptor, separators=(",", ":")).encode() + b"\n"
        first, second = (record(length, i) for i in range(2))
        rejected = b"provider declined stream data"
        run(slot, header + first + second + bytes(8))
        run(slot, header + first + second[:-1] + bytes([second[-1] ^ 1]) + bytes(8), rejected)
        run(slot, header + first + bytes(8), rejected)
        run(slot, header + first + second[:-1], b"failed to fill")
        print("PASS", lane, slot, header.decode().strip(), "records=2", f"bytes={2 * length}",
              "corrupt tail, premature END and truncation rejected")
    run("data-output", b"x" * 65537 + b"\n", b"oversized", ready=False)
    run("audio-output", b'{"encoding":"pcm_f32le"}\n', b"invalid stream", ready=False)
    run("data-output", b'{"encoding":"test/unknown"}\n', b"declined", ready=False)
    print("PASS", lane, "oversized header, invalid format and refused BEGIN")


def main():
    if not __debug__:
        raise SystemExit("Python assertions required")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", type=Path)
    parser.add_argument("--prebuilt", type=Path, help="prebuilt verify_data providers")
    parser.add_argument("--compare-linked", action="store_true",
                        help="also run the same synthetic providers with isolation disabled")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        player = Path(shutil.copy2(args.backend.resolve(strict=True), root))
        (root / "portable.dat").touch()
        plugins = root / "core-plugins"
        plugins.mkdir()
        for slot in ("audio-output", "data-output"):
            build(slot, plugins, args.prebuilt)
        env = dict(os.environ, HOME=temp, XDG_CONFIG_HOME=temp, XDG_DATA_HOME=temp,
                   SDL_AUDIODRIVER="dummy", SDL_VIDEODRIVER="dummy", SDL_JOYSTICK_HIDAPI="0")
        for key in ("STREAMING_CORE_SANDBOX", "STREAMING_MODULES"):
            env.pop(key, None)
        exercise(player, root, env, True)
        if args.compare_linked:
            exercise(player, root, dict(env, STREAMING_CORE_SANDBOX="off"), False)


if __name__ == "__main__":
    main()
