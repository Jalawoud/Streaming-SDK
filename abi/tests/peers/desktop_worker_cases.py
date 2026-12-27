"""Supervised callbacks and virtual USB playback, with no OS device attached."""
import json
import re
from struct import pack

from desktop_cases import _metadata, _packet, _picture
from device_cases import CAPS, READ, _approve, _descriptor


def _background(Scenario):
    s = Scenario("desktop", dict(timeout_ms=3000))
    report = dict(decision={"disposition": "Fulfilled"})
    picture = _packet(report, _packet(*_picture()))
    s.peer("desktop.capture.init")
    s.call("capture.start", dict(init=True, startup_ms=3000, reported=True), None)
    s.peer("desktop.capture", reply=picture)
    s.call("request", result=None)
    s.call("try_wait", result=_metadata(), retry=(4, b"capture queue is full"))
    s.call("take", result=_picture())
    s.peer("desktop.capture", reply=picture)
    s.call("request.wake", result=None)
    s.call("wait.wake", result=_metadata(8, 1001))
    s.call("take", result=_picture(8, 1001))
    s.call("capture.retire", result=None)

    # Cancellation must win even if the provider has already finished startup.
    # Poll its receipt until it is terminal, then start another provider.
    pending = (0, b"false")
    s.peer("desktop.audio.init")
    s.call("audio.start", result=None)
    s.call("audio.cancel", result=None)
    s.error("audio.start", code=4, diagnostic=b"audio queue is full")
    s.error("audio.ready", code=2, diagnostic=b"audio startup cancelled", retry=pending)
    s.peer("desktop.audio.init")
    s.call("audio.start", result=None)
    s.call("audio.ready", result=True, retry=pending)
    packet = pack("<Q", 13) + b"\xf8\xff\xfe"
    s.peer("desktop.audio.packet", pack("<Q", 500), packet)
    s.call("audio.packet", 500, packet)
    s.call("layers.close", result=None)

    warning = dict(operation="provider.cleanup", action="Degrade", audit_id=143,
                   warning="Incomplete cleanup", reason="Provider unavailable",
                   outcome="Retiring sample")
    s.peer("desktop.cleanup.warning", warning)
    s.call("cleanup.enqueue", warning, None)
    s.call("layers.close", result=None)
    # The background callback can arrive on either side of the triggering
    # method's acknowledgement. Require both before sending the next request.
    s.run(subset=True, unordered=True)


def _playback(Scenario):
    s = Scenario("devices")
    source = dict(source="usbip", profile="DualSense", audio="application", desktop_callback=False)
    _approve(s, "provider.open", "input", source)
    s.call("provider.open", source)
    connected = {"GamepadConnected": dict(pad=2, family="PlayStation",
                                          capabilities=dict(CAPS, pcm_haptics=True))}
    pending = dict(operation="moonlight.input", action="Degrade", audit_id=None,
                   warning="USB/IP controller attaching",
                   reason="The receiver has not polled the interrupt endpoint yet",
                   outcome="The latest state is queued for the first read")
    hid = None

    def attach(data):
        nonlocal hid
        descriptor = json.loads(data)
        hid = descriptor["bus_id"]
        return re.fullmatch(r"1-[0-9a-f]{24}", hid) and descriptor == _descriptor(hid)

    _approve(s, "provider.apply", source, connected)
    s.peer("devices.attach", attach, True)
    s.call("provider.apply", connected, dict(ok=True, result=None, decision=dict(
        disposition={"Changed": "Degrade"}, explanation=pending)))

    def writer(usb):
        options = dict(pad=2, usb=usb)
        _approve(s, "pcm.open", 2, options)
        s.call("pcm.open", options, lambda data: json.loads(data) == _descriptor("2" + hid[1:], True))

    def bus(replies):
        return json.loads(replies["pcm.open"])["bus_id"]

    def approve(operation, request, audio=True):
        def authorized(data):
            target = "2" + hid[1:] if audio else hid
            return json.loads(data) == dict(operation=operation, target=target, request=request)
        s.peer("devices.authorize", authorized, dict(operation=operation, allow=True))

    # Send 5 ms of interleaved quad S16LE. Only the rear channels should
    # appear in the controller's waveform, with no change to the pad number.
    writer(False)
    quad = b"".join(pack("<4h", 32767, -32768, i, -i) for i in range(240))
    rear = b"".join(pack("<2h", i, -i) for i in range(240))
    approve("pcm.write", dict(bytes=len(quad)))
    s.call("pcm.write", lambda replies: bus(replies).encode() + b"\n" + quad)
    _approve(s, "provider.feedback", source)
    s.peer("devices.finished", lambda data: json.loads(data) == hid, False)
    effects = [dict(pad=2, effect={"HapticsPcm": list(rear)}),
               dict(pad=2, effect={"MotionRate": dict(sensor="Gyroscope", hz=100)})]
    s.call("provider.feedback", result=dict(ok=True, result=effects,
                                            decision=dict(disposition="Fulfilled")))
    s.call("pcm.close", bus)
    s.error("pcm.close", bus, diagnostic=b"unknown PCM writer")

    # Reopen as a playback-only USB writer. Compare both device descriptors
    # before enabling the alternate streaming interface and sending one packet.
    writer(True)
    descriptor = dict(READ, endpoint=0, length=18, setup=[128, 6, 0, 1, 0, 0, 18, 0])
    approve("provider.transfer", descriptor, audio=False)
    s.call("provider.transfer", lambda r: dict(bus_id="1" + bus(r)[1:], transfer=descriptor),
           dict(status=0, actual=18, data=[18, 1, 0, 2, 0, 0, 0, 64, 76, 5, 230, 12, 0, 1, 1, 2, 3, 1]))

    def transfer(request, data=None):
        approve("pcm.transfer", request)
        s.call("pcm.transfer", lambda r: dict(bus_id=bus(r), transfer=request),
               dict(status=0, actual=request["length"], data=data or []))

    transfer(descriptor, [18, 1, 0, 2, 239, 2, 1, 64, 76, 5, 230, 12, 0, 1, 0, 0, 0, 1])
    transfer(dict(READ, endpoint=0, length=0, input=False, setup=[1, 11, 1, 0, 1, 0, 0, 0]))
    transfer(dict(READ, endpoint=3, length=384, input=False, data=list(quad[:384])))
    s.call("pcm.close", bus)
    s.peer("devices.close", lambda data: json.loads(data) == hid)
    s.call("provider.close")
    s.run(subset=True)


def run(Scenario):
    _background(Scenario)
    _playback(Scenario)
