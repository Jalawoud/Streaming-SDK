"""Virtual input, controller feedback and host output with no native devices."""
import hashlib
import json
import os
from pathlib import Path
import re
from tempfile import TemporaryDirectory
from unittest.mock import patch


CAPS = dict(rumble=True, touchpad=False, accelerometer=False, gyroscope=True,
            rgb=True, pcm_haptics=False)
REPORT = dict(pad=2, address=[1, 2, 3, 4, 5, 6], capabilities=CAPS)
PRESS = {"GamepadButton": dict(pad=2, usage=1, pressed=True)}
OUTPUT = bytes([2, 1, 4, 255, 2]) + bytes(40) + bytes([12, 34, 56])
EFFECTS = [{"Rumble": dict(low=514, high=65535)}, {"Lightbar": [12, 34, 56]}]
READ = dict(endpoint=1, input=True, length=11, setup=[0]*8, interval=1, data=[])
DENIED = b"host did not authorize this device operation"


def _approve(s, operation, target, request=None, allow=True):
    s.peer("devices.authorize", dict(operation=operation, target=target, request=request),
           dict(operation=operation, allow=allow))


def _descriptor(bus_id, audio=False):
    return {
        "path": "/sys/devices/virtual/usb/" + bus_id, "bus_id": bus_id,
        "bus": 2 if audio else 1, "number": 3, "speed": 2,
        "vendor": 0x054c, "product": 0x0ce6, "revision": 0x0100,
        "class": [0xef, 2, 1] if audio else [0, 0, 0],
        "configuration": 1, "configurations": 1,
        "interfaces": [[1, 1, 32], [1, 2, 32]] if audio else [[3, 0, 0]],
    }


def _hid(s):
    # Compare all 64 bytes except the four-byte device clock.
    report = bytearray(64)
    report[:9] = bytes([1, 128, 128, 128, 128, 0, 0, 1, 0x28])
    report[23] = 32
    report[33] = report[37] = 128
    report[53:55] = b"\x2a\x0c"
    digest = "73153bb145cf0e6c87bcbabb2fb30cc289470e495bb5e962a65397c710e3df18"
    s.call("report.descriptor", result=lambda b: hashlib.sha256(b).hexdigest() == digest)
    s.call("report.open", REPORT)
    s.call("report.feature", 9, [9, *REPORT["address"], 8, 0x25, 0] + [0]*10)
    s.call("report.feature", 0, None)
    s.error("report.apply", {"GamepadArrival": {"pad": 1}},
            diagnostic=b"wrong or disconnected report slot")
    s.call("report.apply", PRESS)
    s.call("report.input", result=lambda b: b[:28] + bytes(4) + b[32:] == report)
    s.call("report.output", OUTPUT[:-1], [])
    s.call("report.output", OUTPUT, EFFECTS)
    s.call("report.close")
    s.error("report.input", diagnostic=b"open a DualSense report first")

    # A blocked open leaves the slot free. Read the first 11 HID bytes after
    # applying a mapped SDL sample and an independent button change.
    bus = "1-pad"
    cfg = dict(REPORT, bus_id=bus, profile="DualSense")
    _approve(s, "pad.open", bus, cfg, allow=False)
    s.error("pad.open", cfg, code=2, diagnostic=DENIED)
    _approve(s, "pad.open", bus, cfg)
    s.call("pad.open", cfg)
    s.call("pad.profile", result="DualSense")
    s.call("pad.info", result=_descriptor(bus))
    sample = dict(buttons=0, axes=[-32768, 0, 32767, 0, 32767, 0])
    for method, request in (("pad.apply_sdl", sample), ("pad.apply", PRESS)):
        _approve(s, method, bus, request)
        s.call(method, request)
    s.call("pad.reads", result=0)
    _approve(s, "pad.transfer", bus, READ)
    s.call("pad.transfer", READ, dict(status=0, actual=11,
                                      data=[1, 0, 128, 255, 128, 255, 0, 1, 0x28, 4, 0]))
    s.call("pad.reads", result=1)
    write = dict(READ, endpoint=2, input=False, length=len(OUTPUT), data=list(OUTPUT))
    _approve(s, "pad.transfer", bus, write)
    s.call("pad.transfer", write, dict(status=0, actual=len(OUTPUT), data=[]))
    for expected in (EFFECTS, []):
        _approve(s, "pad.feedback", bus)
        s.call("pad.feedback", result=expected)
    s.call("pad.close")


def _provider(s):
    source = dict(source="usbip", profile="DualSense", audio="application", desktop_callback=True)
    _approve(s, "provider.open", "input", source)
    s.call("provider.open", source)
    success = dict(ok=True, result=None, decision={"disposition": "Fulfilled"})
    idle = dict(success, result=[])
    key = {"Key": dict(usage=4, pressed=True)}
    failure = dict(operation="devices.desktop.apply", action="FailOperation", audit_id=35,
                   warning="Input unavailable", reason="Focus changed", outcome="Skipped the key")
    decision = dict(disposition={"Changed": "FailOperation"}, explanation=failure)
    for reply in (dict(ok=False, result=None, decision=decision), success):
        _approve(s, "provider.apply", source, key)
        s.peer("devices.desktop.apply", key, reply)
        s.call("provider.apply", key, reply)

    # Session bus IDs are freshly allocated. Check the linked HID and audio
    # descriptors, poll and final close against this exact attachment.
    bus = None

    def attached(data):
        nonlocal bus
        info = json.loads(data)
        bus = info["bus_id"]
        return re.fullmatch(r"1-[0-9a-f]{24}", bus) and info == _descriptor(bus)

    def same_bus(data):
        return json.loads(data) == bus

    connected = {"GamepadConnected": dict(pad=2, family="PlayStation",
                                          capabilities=dict(CAPS, pcm_haptics=True))}
    pending = dict(operation="moonlight.input", action="Degrade", audit_id=None,
                   warning="USB/IP controller attaching",
                   reason="The receiver has not polled the interrupt endpoint yet",
                   outcome="The latest state is queued for the first read")
    _approve(s, "provider.apply", source, connected)
    s.peer("devices.attach", attached, True)
    s.call("provider.apply", connected,
           dict(success, decision=dict(disposition={"Changed": "Degrade"}, explanation=pending)))
    writer = dict(pad=2, usb=False)
    _approve(s, "pcm.open", 2, writer)
    s.call("pcm.open", writer, lambda data: json.loads(data) == _descriptor("2" + bus[1:], True))
    _approve(s, "pcm.open", 2, writer)
    s.error("pcm.open", writer, code=2, diagnostic=lambda data: b"already exists" in data)

    # The controller wrapper must preserve another slot's waveform and
    # append its own motion request without changing either destination.
    wave = dict(pad=1, effect={"HapticsPcm": [0, 255, 128, 1]*240})
    _approve(s, "provider.feedback", source)
    s.peer("devices.desktop.feedback", reply=dict(success, result=[wave]))
    s.peer("devices.finished", same_bus, False)
    rate = {"MotionRate": dict(sensor="Gyroscope", hz=100)}
    s.call("provider.feedback", result=dict(success, result=[wave, dict(pad=2, effect=rate)]))
    removed = {"GamepadState": dict(pad=2, active_mask=0, buttons=0, left_trigger=0,
                                    right_trigger=0, left_x=0, left_y=0, right_x=0, right_y=0)}
    _approve(s, "provider.apply", source, removed)
    s.peer("devices.close", same_bus)
    s.call("provider.apply", removed, success)
    _approve(s, "provider.feedback", source)
    s.peer("devices.desktop.feedback", reply=idle)
    stop = {"Rumble": dict(low=0, high=0)}
    s.call("provider.feedback", result=dict(success, result=[dict(pad=2, effect=stop)]))

    # A cached address from another session cannot select a local writer.
    descriptor = dict(READ, endpoint=0, length=18, setup=[128, 6, 0, 1, 0, 0, 18, 0])
    for op, target, diagnostic in (
        ("provider.transfer", "1-old", b"unknown USB/IP bus"),
        ("pcm.transfer", "2-old", b"no PCM writer for this bus and mode"),
    ):
        _approve(s, op, target, descriptor)
        s.error(op, dict(bus_id=target, transfer=descriptor), diagnostic=diagnostic)
    s.error("pcm.write", b"2-old\n" + bytes(8), diagnostic=b"no PCM writer for this bus and mode")
    s.error("pcm.close", "2-old", diagnostic=b"unknown PCM writer")
    s.peer("devices.desktop.cleanup")
    s.call("provider.close")
    s.call("provider.close")


def _output(Scenario):
    seat = dict(target="seat.2", bounds=[-1920, -1080, 0, 0])
    s = Scenario("output", seat)
    # A missing private pin file selects the bundled fallback without ever
    # consulting real update sources. Both selections are pinned for life.
    fallback = dict(source="fallback", warning="provider selection failed, using bundled implementation")
    for method, module, contract in (
        ("pointer.select", "host.input.pointer", "pointer-output/1"),
        ("desktop.select", "host.input.desktop", "desktop-input/1"),
    ):
        details = dict(module=module, contract=contract)
        s.peer("output.authorize", dict(seat, operation=method, details=details), {"allow": True})
        s.call(method, result=fallback)
        s.error(method, code=2, diagnostic=b"device provider already pinned")
    s.call("pointer.is_updated", result=False)
    pen = dict(kind="pen", slot=1, phase="move", touching=True, buttons=2, eraser=True,
               sample=dict(x=300, y=500, pressure=32768, rotation=90, tilt=45))
    s.error("pointer.convert", dict(pen, sample=dict(pen["sample"], tilt=91)),
            diagnostic=b"invalid tracking, rotation or tilt")
    keys = [(330, 1), (320, 0), (321, 1), (331, 0), (332, 1), (329, 0)]
    axes = [(0, 300), (1, 500), (24, 32768), (25, 0), (26, -45), (27, 0)]
    expected = [dict(kind=k, code=c, value=v) for k, pairs in ((1, keys), (3, axes))
                for c, v in pairs]
    for method in ("pointer.bundled", "pointer.convert"):
        s.call(method, pen, expected)
    # The release selects the old touch slot and clears the tracking ID.
    release = dict(kind="touch", slot=3, phase="up", touching=False,
                   tracking=-1, sample=dict(x=300, y=500))
    s.call("pointer.convert", release, [dict(kind=1, code=330, value=0),
                                        dict(kind=3, code=47, value=3),
                                        dict(kind=3, code=57, value=-1)])

    # Only an idle wheel event receives approval. It generates no OS input.
    wheel = dict(kind="wheel", x=0, y=0)
    details = dict(source="fallback", event=dict(kind=3, x=0, y=0, code=0, down=0))
    request = dict(seat, operation="desktop.send", details=details)
    s.peer("output.authorize", request, {"allow": False})
    s.error("desktop.send", wheel, code=2, diagnostic=b"device output denied by host")
    s.peer("output.authorize", request, {"allow": True})
    s.call("desktop.send", wheel, None)
    with TemporaryDirectory(dir=Path.cwd()) as private:
        with patch.dict(os.environ, STREAMING_MODULES=str(Path(private) / "missing.json")):
            s.run(subset=True)


def run(Scenario):
    s = Scenario("devices")
    _hid(s)
    _provider(s)
    # Failure to obtain host approval must never attempt Linux device I/O.
    spec = dict(name="Fixture pointer", keys=[272], layout=dict(kind="basic", relative=[0, 1]))
    _approve(s, "uinput.open", "linux.uinput", spec, allow=False)
    s.error("uinput.open", spec, code=2, diagnostic=DENIED)
    no_device = b"open a Linux input device first"
    s.error("uinput.key", dict(code=272, pressed=True), diagnostic=no_device)
    for axis in ("absolute", "relative"):
        s.error(f"uinput.{axis}", dict(code=0, value=1), diagnostic=no_device)
    s.error("uinput.sync", diagnostic=no_device)
    s.error("uinput.release", None, diagnostic=no_device)
    s.call("uinput.destroy")
    linux = dict(source="linux", gamepad="xbox_one", pcm_negotiated=False,
                 player_one=dict(family="Xbox", resume=False))
    _approve(s, "provider.open", "input", linux, allow=False)
    s.error("provider.open", linux, code=2, diagnostic=DENIED)
    s.error("player.park", diagnostic=b"no player one route")
    s.call("player.release")
    s.run(subset=True)
    _output(Scenario)
