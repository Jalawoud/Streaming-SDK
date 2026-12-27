"""Host display grants, provider callbacks and synthetic CPU capture."""
import json
from pathlib import Path
import subprocess
import sys


def run(Scenario):
    _display(Scenario)
    _broker(Scenario)
    _stream(Scenario)
    _frames(Scenario)


def _broker(Scenario):
    # The service process must still present its own, host-bound resources.
    s = Scenario("display", dict(process="capture_broker"))
    auth = dict(method="capture.serve", source="service_manager", request=None)
    s.error("capture.open", code=3, diagnostic=b"unsupported operation")
    s.error("capture.serve", {"socket": 1}, diagnostic=b"expected empty display input")
    s.peer("display.authorize", auth, False)
    s.error("capture.serve", code=2, diagnostic=b"display operation denied by host")
    s.peer("display.authorize", auth, True)
    s.error("capture.serve", diagnostic=b"missing resource or wrong kind")
    s.run(subset=True)


def _display(Scenario):
    source = dict(card=7, connector=2147483620)
    snapshot = dict(revision=8, values=source)
    mode = dict(width=1600, height=900, refresh_millihz=59940)
    existing = dict(mode, manage=False, exclusive=False)

    def grant(method, request=None, *, allowed=False):
        s.peer("display.authorize", dict(method=method, source=source, request=request), allowed)

    def status(raw):
        result = json.loads(raw)
        return type(result.pop("is_wayland")) is bool and result == dict(
            route="existing", decision=dict(disposition="Fulfilled"),
            owned_extension=False, owns_sdr=False,
            used_layout_fallback=False, used_refresh_fallback=False)

    def fields(raw):
        return [(v["key"], v["kind"], v["default"]) for v in json.loads(raw)["fields"]]

    # The unmanaged route reserves a synthetic connector name in memory.
    # It never opens the display control channel or acquires a lease.
    s = Scenario("display", dict(source=snapshot, diagnostics=True))
    s.call("schema", result=lambda b: fields(b) == [
        ("manage", "boolean", True), ("exclusive", "boolean", True)])
    s.call("capture.schema", result=lambda b: fields(b) == [
        ("card", "integer", -1), ("connector", "integer", 1)])
    s.call("capture.source", result=source)
    grant("prepare", dict(existing, hdr=False), allowed=True)
    s.call("prepare", existing, status)
    grant("status", allowed=True)
    s.call("status", result=status)
    grant("monitor_ready", allowed=True)
    warning = dict(warning="Remote Monitor could not verify its private output",
                   reason="KScreen did not confirm an owned, active, separate screen at the selected mode",
                   outcome="This connection cannot capture the monitor. Other displays are unchanged.",
                   operation="feature.warning", action="Degrade", audit_id=None)
    s.peer("display.diagnostic", dict(module="vibeshine.display-engine", record=warning))
    s.call("monitor_ready", result=False)
    grant("request_sdr_repair", allowed=True)
    s.error("request_sdr_repair", code=2, diagnostic=b"display session does not own SDR")
    denied = b"display operation denied by host"
    grant("placement.begin_before", 100)
    s.error("placement.begin_before", 100, 2, denied)
    s.call("retire")
    s.error("status", diagnostic=b"prepare a display first")
    s.run(subset=True)

    # Read the generation of this test's own child. The connector stays
    # unmanaged and no window watcher, output or capture device is opened.
    with subprocess.Popen([sys.executable, "-B", "-c", "import sys; sys.stdin.read()"],
                          stdin=subprocess.PIPE, start_new_session=True) as child:
        fields = Path(f"/proc/{child.pid}/stat").read_text().rsplit(")", 1)[1].split()
        assert int(fields[2]) == child.pid
        s = Scenario("display", dict(source=snapshot))
        grant("prepare_hdr", dict(existing, hdr=True), allowed=True)
        s.call("prepare_hdr", dict(existing, hdr=True), status)
        grant("placement.group_identity", child.pid, allowed=True)
        s.call("placement.group_identity", child.pid, [child.pid, int(fields[19])])
        s.call("retire")
        s.run(subset=True)
    assert child.returncode == 0

    # Cancel at the synchronous preflight gate, before the SDK starts a worker.
    s = Scenario("display", dict(source=snapshot, watch_cancel=True))
    grant("prepare_hdr", dict(existing, hdr=None), allowed=True)
    s.peer("display.cancelled", reply=True)
    s.error("prepare_hdr", existing, 2, b"display preparation cancelled")
    grant("prepare_monitor", dict(mode, hdr=True, manage=True, exclusive=False))
    s.error("prepare_monitor", dict(mode, hdr=True), 2, denied)
    grant("placement.begin", dict(prepared=False))
    s.error("placement.begin", code=2, diagnostic=denied)
    grant("placement.group_identity", 4201)
    s.error("placement.group_identity", 4201, 2, denied)
    s.error("placement.arm", diagnostic=b"placement operation out of order")
    s.error("placement.watch", dict(pid=4202, track_descendants=False),
            diagnostic=b"placement operation out of order")
    s.call("placement.stop")
    grant("capture.open")
    s.error("capture.open", code=2, diagnostic=denied)
    s.error("capture.next", diagnostic=b"open Virtual Screen capture first")
    s.call("capture.close")
    s.call("retire")
    s.run(subset=True)


def _stream(Scenario):
    s = Scenario("capture", dict(deadzone=100, invert_left_y=True, limiter_keys=["GAME_CAP"],
                                 hooks=dict(capture=["filter"], guarded=True)))
    s.peer("limiter.prepare", 59940, dict(OTHER_CAP="60"))
    s.error("limiter.prepare", 59940, 2, b"unapproved limiter key")
    edits = dict(DXVK_FRAME_RATE="59.94", MANGOHUD=None, GAME_CAP="60")
    s.peer("limiter.prepare", 59940, edits)
    s.call("limiter.prepare", 59940, edits)

    state = dict(pad=1, active_mask=2, buttons=0, left_trigger=0, right_trigger=12,
                 left_x=95, left_y=-32768, right_x=120, right_y=0)
    s.peer("input.apply", dict(GamepadState=dict(state, left_x=0, left_y=32767)))
    s.call("input.apply", dict(GamepadState=state))
    effect = dict(Rumble=dict(low=300, high=50))
    s.peer("input.feedback", reply=[dict(pad=16, effect=effect)])
    s.error("input.feedback", code=2, diagnostic=b"invalid controller slot")
    feedback = [dict(pad=1, effect=effect)]
    s.peer("input.feedback", reply=feedback)
    s.call("input.feedback", result=feedback)

    raw, filtered, encoded = b"\0\xff\n", b"\0\x88\n", b"\0\0\1\x65\xff"
    s.peer("hook.capture.filter.active", reply=True)
    s.peer("hook.capture.filter.before")
    s.peer("capture.frame", reply=raw)
    s.peer("hook.capture.filter.active", reply=True)
    s.peer("hook.capture.filter.after", raw, b"\2" + filtered)
    s.call("capture.frame", result=filtered)
    s.peer("video.encode", filtered)  # Buffered output.
    s.call("video.encode", filtered)
    s.peer("hook.capture.filter.active", reply=False)
    s.peer("capture.frame")  # Idle capture must skip the encoder.
    s.call("capture.encode")
    s.peer("hook.capture.filter.active", reply=True)
    s.peer("hook.capture.filter.before")
    s.peer("capture.frame", reply=raw)
    s.peer("hook.capture.filter.active", reply=False)  # No return hook after revocation.
    s.peer("video.encode", raw, encoded)
    s.call("capture.encode", result=encoded)
    for stage in ("video", "capture", "input"):
        s.peer(stage + ".cleanup")
    s.call("cleanup")
    s.call("cleanup")
    s.error("input.feedback", diagnostic=b"stream callback required or already closed")
    s.run(subset=True)


def _frames(Scenario):
    def packet(header, pixels):
        return json.dumps(header, separators=(",", ":")).encode() + b"\n" + pixels

    s = Scenario("capture")
    s.call("black.open", [2, 2])
    black = b"\0\0\0\xff" * 4
    s.call("black.frame", result=black)
    cpu = dict(width=2, height=2, format="Rgba8", planes=[dict(offset=0, stride=8)],
               sequence=2, timestamp_ns=9876543210, color=dict(space="Srgb", range="Full", hdr=None))
    s.call("black.packet", cpu["timestamp_ns"], (dict(Cpu=cpu), black))

    # Row and pixel padding are stripped. A truncated update preserves the last good plane.
    plane = dict(width=2, height=2, row_stride=12, pixel_stride=5, sequence=4, timestamp_ns=125)
    first = packet(dict(plane, sequence=3, timestamp_ns=100), bytes(21))
    latest = packet(plane, bytes(range(21)))
    pixels = bytes([0, 1, 2, 3, 5, 6, 7, 8, 12, 13, 14, 15, 17, 18, 19, 20])
    header = dict(Cpu=dict(cpu, sequence=4, timestamp_ns=125, color=None))
    s.call("android.open")
    s.call("android.submit", first, "Queued")
    s.call("android.submit", latest, "Replaced")
    s.error("android.submit", latest[:-1], diagnostic=lambda b: b"Invalid RGBA_8888" in b)
    s.call("android.capture", result=(header, pixels))
    s.call("android.capture")
    s.call("android.submit", latest, "Queued")
    s.call("android.close")
    s.error("android.capture", diagnostic=b"projection is closed")
    s.call("android.open")
    s.call("android.capture")
    s.call("android.close")

    frame = packet(header, pixels)
    s.peer("native.frame")
    s.call("native.capture", result=False)
    s.peer("native.frame", reply=frame)
    s.peer("native.observe", (header, pixels))
    s.call("native.capture", result=True)
    s.peer("native.frame", reply=frame[:-1])
    s.error("native.pipeline", code=2, diagnostic=lambda b: b"extends past the supplied bytes" in b)
    s.peer("native.frame", reply=frame)
    s.peer("native.encode", (header, pixels), b"\x01\0\x02")
    s.call("native.pipeline", result=b"\x01\0\x02")
    s.peer("native.encode", (header, pixels), b"\xff\0")
    s.call("native.encode", frame, b"\xff\0")
    s.peer("video.cleanup")
    s.peer("capture.cleanup")
    s.call("cleanup")
    s.error("black.frame", diagnostic=b"black source is not open")
    s.run(subset=True)
