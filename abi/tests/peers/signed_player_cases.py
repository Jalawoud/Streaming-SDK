"""Signed, device-free standalone decoder and launcher for GNU consumers."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from unittest.mock import patch


PINS = Path("player-modules/pins.json")
TARGET = "x86_64-pc-windows-gnu" if os.name == "nt" else "x86_64-unknown-linux-gnu"


def prepare(abi):
    """Install once through the SDK's real application grants in check.sh's scratch dir."""
    sys.path[:0] = [str(abi / "bindings/python"), str(abi.parent / "modules")]
    from publish import publish
    from streaming_sdk import SDK

    root = PINS.resolve().parent
    root.mkdir(mode=0o700)
    with TemporaryDirectory(dir=root) as temp:
        work = Path(temp)
        key = work / "fixture.key"
        subprocess.run(["openssl", "genpkey", "-algorithm", "Ed25519", "-out", key], check=True)
        public = subprocess.check_output(
            ["openssl", "pkey", "-in", key, "-pubout", "-outform", "der"]
        )[-32:].hex()
        sources = {"client.video.decoder": abi / "src/players/fixture.c",
                   "client.launcher.input": abi.parent / "client/qt/tests/launcher_input_fixture.c"}
        pins = {m: dict(repository=str(work / m), key=public, native=True) for m in sources}
        PINS.write_text(json.dumps(pins))
        os.environ["STREAMING_MODULES"] = str(PINS.resolve())
        os.environ.pop("STREAMING_MODULAR_CLIENT", None)
        sdk = SDK(os.environ["STREAMING_ABI_LIBRARY"])
        with sdk.open("players") as player, player.share("client_launcher_input") as launcher, \
                decoder_registration(player) as (config, services), \
                sdk.open("updates", config, services=[*services, launcher]) as updates:
            inventory = json.loads(updates.call("inventory"))
            assert [item["id"] for item in inventory] == list(sources)
            for item in inventory:
                name = item["id"]
                assert item["target"] == TARGET
                binary = work / (name + (".dll" if os.name == "nt" else ".so"))
                cc = ["gcc", "-Wl,--export-all-symbols"] if os.name == "nt" else ["cc", "-fPIC"]
                subprocess.run([*cc, "-std=c11", "-shared", "-Wall", "-Wextra",
                                "-Werror", "-pedantic", sources[name], "-o", binary], check=True)
                publish(work / name, key, binary, name, item["contract"], TARGET, "2.0.0")
                outcome = updates.call_json("execute", dict(id=name, action="update"))
                assert outcome == dict(id=name, version="2.0.0", status="selected")


def run(Scenario):
    with patch.dict(os.environ, STREAMING_MODULES=str(PINS.resolve())):
        os.environ.pop("STREAMING_MODULAR_CLIENT", None)
        s = Scenario("players")
        decoder(s)
        launcher(s)
        s.run(prefix=("decoder.", "launcher."))


def decoder(s):
    module = dict(id="client.video.decoder", contract="ffmpeg-decoder/1", target=TARGET)
    update = dict(module, operation="decoder.updated", request=dict(clock=None))
    s.peer("players.authorize", update, True)
    s.call("decoder.updated", {}, True)
    software = dict(width=3, height=3, format=1)
    pyro = dict(software, format=0x10000)

    def authorize(mode, allow=True):
        request = dict(mode, system_hardware=False, vaapi_path=None)
        s.peer("players.authorize", dict(module, operation="decoder.open", request=request), allow)

    # Selecting a library conveys no permission to start a decoder.
    authorize(software, False)
    s.error("decoder.open", software, 2, b"application denied player module operation")
    authorize(software)
    s.call("decoder.open", software, dict(frame_bytes=17))
    s.call("decoder.counts", result=dict(acquired=0, released=0))

    last = 0

    def clock(stamp):
        nonlocal last
        if type(stamp) is not int or not last <= stamp < 2**64:
            return False
        last = stamp
        return True

    meta = dict(tags=[77, 4100, 1, 0], receive_us=51, reassembled_us=90,
                lost_packets=2, modeled_lead_us=1200, capture_host_us=2**60 + 7)

    def picture(pixels, **fields):
        def matches(raw):
            header, lf, body = raw.partition(b"\n")
            value = json.loads(header)
            stamp = value["meta"].pop("decode_submit_us")
            expected = dict(fields, meta=meta)
            return (lf == b"\n" and body == pixels and clock(stamp)
                    and json.dumps(value, sort_keys=True) == json.dumps(expected, sort_keys=True))
        return matches

    def unit(first, **options):
        return json.dumps(dict(meta=meta, **options)).encode() + b"\n" + bytes([first, 0])

    # The fixture accepts exactly two bytes. The first becomes all 17 bytes
    # of a full 3x3 YUV420 frame, including the two rounded-up chroma planes.
    s.call("decoder.clock", result=lambda raw: clock(json.loads(raw)))
    s.call("decoder.send", unit(255), 0)
    s.call("decoder.receive", result=picture(b"\xff"*17, status="frame"))
    s.call("decoder.clock", result=lambda raw: clock(json.loads(raw)))
    s.call("decoder.counts", result=dict(acquired=1, released=1))
    s.call("decoder.receive")
    s.call("decoder.send", unit(2), 0)
    s.error("decoder.receive", code=2,
            diagnostic=b"decoder could not output a complete planar frame (-2): missingpacket")
    s.call("decoder.failure", result="missingpacket")
    s.call("decoder.reset", result=None)
    s.call("decoder.failure", result=None)
    s.call("decoder.close", result=None)

    # The same native failure is recoverable only with a mapped PyroWave unit.
    # Re-selecting the process-resident table must not initialize it twice.
    s.peer("players.authorize", update, True)
    s.call("decoder.updated", {}, True)
    authorize(pyro)
    s.call("decoder.open", pyro, dict(frame_bytes=17))
    packet_map = dict(packets=[dict(size=2, flags=2)], critical_packets=1)
    rejected = unit(2, **packet_map)
    good = unit(10, **packet_map)
    s.call("decoder.send", good, 0)
    s.error("decoder.send", rejected, diagnostic=b"receive or reset the pending PyroWave picture first")
    s.call("decoder.reset", result=None)
    s.call("decoder.receive")
    s.call("decoder.send", rejected, 0)
    s.call("decoder.receive", result=picture(b"", status="skipped", reason="missingpacket"))
    s.call("decoder.send", good, 0)
    s.call("decoder.receive", result=picture(b"\n"*17, status="frame"))
    s.call("decoder.counts", result=dict(acquired=1, released=1))
    s.call("decoder.close", result=None)
    s.error("decoder.receive", diagnostic=b"open decoder first")


def launcher(s):
    approval = dict(id="client.launcher.input", contract="launcher-input/1", target=TARGET,
                    operation="launcher.open", request=dict(selected=True, bundled=None))
    selected = dict(source="selected", reason=None)
    idle = dict(selected, samples=[dict(id=42, family=3, buttons=0)])
    pressed = dict(selected, samples=[dict(id=42, family=3, buttons=1)])
    s.peer("players.authorize", approval, True)
    s.call("launcher.open", {}, selected)
    s.call("launcher.poll", result=idle)
    s.call("launcher.poll", result=pressed)
    s.call("launcher.action", dict(family=3, pressed=1), dict(action=2, fallback=False))
    s.error("launcher.action", dict(family=4, pressed=1),
            diagnostic=b"invalid pad family or pressed buttons")
    s.call("launcher.action", dict(family=0, pressed=1), dict(action=0, fallback=False))
    # Only a playback handoff resets this provider's held button.
    s.call("launcher.suspend", False, None)
    s.call("launcher.poll", result=pressed)
    s.call("launcher.suspend", True, None)
    s.call("launcher.poll", result=idle)
    s.call("launcher.close", result=None)
    s.error("launcher.poll", diagnostic=b"open launcher input first")


@contextmanager
def decoder_registration(player):
    if os.name == "nt":
        # The integrated player's validator export is Linux-only. This
        # trusted standalone application registers its own signed library
        # with the public descriptor from modules/decode/src/lib.rs.
        descriptor = dict(id="client.video.decoder", contract="ffmpeg-decoder/1", target=TARGET,
                          bundled="0.1.0", limit=32 << 20, validate="library")
        yield dict(modules=[descriptor]), []
    else:
        with player.share("client_decode") as decode:
            yield {}, [decode]


if __name__ == "__main__":
    prepare(Path(sys.argv[1]).resolve())
