"""Explicit device-free subset, with no loopback servers or worker launches."""
import importlib
import json
import os
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import traceback

import common_cases
import device_cases
import display_cases
import headless_vectors
import package_cases
import portable_playback_cases
import scenarios
import session_worker_cases
import update_cases
from scenarios import Scenario


def binary():
    # Force interactive control indices through both LF (10) and DOS EOF (26).
    # Every method has a binary payload even when a library is used through C++.
    data = bytes(range(256))
    s = Scenario("bridge")
    s.peer("invoke", data, data[::-1])
    s.call("invoke", data, data[::-1])
    s.run(subset=True)
    s = Scenario("bridge", peer=False)
    for i in range(27):
        payload = data[i:] + data[:i]
        s.call("echo", lambda _, body=payload: body, payload)
    s.run(subset=True)


def devices():
    # The USB/IP provider's desktop and USB endpoints are scripted callbacks.
    # Do not invoke the Linux uinput cases or the authorized desktop send.
    s = Scenario("devices")
    device_cases._hid(s)
    device_cases._provider(s)
    # macOS-only endpoints must stay unavailable in both tested builds.
    for method in ("provider.desktop_available", "provider.macusbip_available", "provider.position"):
        s.error(method, code=3, diagnostic=b"unsupported operation")
    s.run(subset=True)


def output():
    seat = dict(target="seat.2", bounds=[-1920, -1080, 0, 0])
    s = Scenario("output", seat)
    s.call("phase.ends", "cancel_all", True)
    s.call("phase.ends", "buttons", False)
    s.call("sample.tilt_axes", dict(rotation=90, tilt=45), [-45, 0])
    s.call("sample.tilt_axes", dict(tilt=45), None)
    pen = dict(kind="pen", slot=1, phase="move", touching=True, eraser=True, buttons=2,
               sample=dict(x=65535, y=65535, pressure=32768, rotation=90, tilt=45))
    s.call("pointer.request", pen,
           lambda b: (r := json.loads(b))["kind"] == 2 and r["bounds"] == seat["bounds"]
           and r["eraser"] == 1 and r["phase"] == 3)

    def refuse(method, details, data=b""):
        s.peer("output.authorize", dict(seat, operation=method, details=details), dict(allow=False))
        s.error(method, data, 2, b"device output denied by host")

    refuse("pointer.select", dict(module="host.input.pointer", contract="pointer-output/1"))
    refuse("desktop.select", dict(module="host.input.desktop", contract="desktop-input/1"))
    # Only convert the in-memory pen record. All event submissions are denied.
    plans = []

    def converted(raw):
        record = json.loads(raw)
        plans.append(record)
        if os.name == "nt":
            ok = (record["kind"] == "pen" and record["point"] == [-1, -1]
                  and record["tilt"] == [-45, 0] and record["pressure"] == 512)
        else:
            ok = record[10:12] == [dict(kind=3, code=26, value=-45), dict(kind=3, code=27, value=0)]
        return ok and plans[0] == record

    s.call("pointer.bundled", pen, converted)
    s.call("pointer.convert", pen, converted)
    s.call("pointer.is_updated", result=False)
    wheel = dict(kind="wheel", x=0, y=0)
    event = dict(kind=3, x=0, y=0, code=0, down=0)
    s.call("desktop.event", wheel, event)
    refuse("desktop.send", dict(source="bundled", event=event), wheel)
    if os.name == "nt":
        refuse("desktop.submit", dict(source="bundled", event=event), wheel)
        refuse("vhf.select", dict(module="host.input.controller", contract="vhf-port/1"))
        s.call("vhf.is_updated", result=False)
        refuse("vhf.candidate", dict(index=0, source="bundled"), 0)
        s.error("vhf.exchange", {}, 2, b"no VHF device")
        s.error("vhf.close", code=2, diagnostic=b"no VHF device")
    s.run(subset=True)


def windows_display():
    # Deny each request before enumeration, display setup or service entry.
    denied = b"display operation denied by host"

    def refuse(method, source, request=None):
        s.peer("display.authorize", dict(method=method, source=source, request=request), False)
        s.error(method, b"" if request is None else request, 2, denied)

    s = Scenario("display")
    for name in ("outputs", "bindings", "driver.inspect", "driver.supports_owned_leases",
                 "remote.active", "remote.snapshot", "remote.matches"):
        refuse("windows." + name, "current_windows_session")
    mode = dict(width=800, height=600, refresh_millihz=60000)
    refuse("windows.prepare", "sample", dict(device_name="sample", monitor_interface=None,
                                             mode=mode, allow_temporary_mode=False))
    refuse("windows.virtual.prepare", "create", dict(mode=mode, selection="create", hdr=False,
                                                      identity=None, layout=None))
    s.error("windows.remote.prepare_hdr", mode, diagnostic=b"pin a remote snapshot first")
    s.error("status", diagnostic=b"no Windows display session")
    s.call("retire")
    s.run(subset=True)
    for process, method, source in (("remote_hdr", "windows.remote.activate_hdr", "inherited_remote_binding"),
                                    ("display_service", "windows.service.run", "service_control_manager")):
        s = Scenario("display", dict(process=process))
        refuse(method, source)
        s.run(subset=True)


def database():
    with TemporaryDirectory(dir=Path.cwd()) as root:
        package_cases._packages(Scenario, Path(root), private_only=True)
        package_cases._database(Scenario, Path(root))
        package_cases._updates(Scenario, Path(root))
        package_cases._sessions(Scenario, Path(root))


def groups():
    yield "binary", binary
    for item in (scenarios.discovery, scenarios.audio, scenarios.hooks, scenarios.usbip,
                 scenarios.sound, scenarios.clipboard, scenarios.scheduling, scenarios.native_hooks):
        yield item.__name__, item
    # Skip installed codec lookup. The signed players use a private test feed.
    # The listener has a trusted host resource for the test library only.
    yield "portable", lambda: portable_playback_cases.linked(Scenario, include_library=True)
    yield "listener", lambda: session_worker_cases._listener(Scenario, resources="portable.library")
    for item in (common_cases.bridge, common_cases.cooperative, common_cases.reporting,
                 common_cases.negotiate, common_cases.portable,
                 session_worker_cases._publication, session_worker_cases._protocol_hook,
                 session_worker_cases._protocol_callbacks, session_worker_cases._owner,
                 session_worker_cases._registry, session_worker_cases._helper,
                 display_cases._stream, display_cases._frames):
        yield item.__module__ + "." + item.__name__, lambda item=item: item(Scenario)
    yield "devices", devices
    yield "output", output
    yield "database", database
    yield "updates", lambda: update_cases.run(Scenario, private_only=True)
    if os.name == "nt":
        yield "windows_display", windows_display
    for name in ("admission", "application", "broker", "client", "client_share", "control",
                 "desktop", "desktop_worker", "diagnostic", "encoder", "extension", "host_share", "interface",
                 "keymap", "manager", "repository", "security", "session", "signed_player", "state",
                 "worker_stdio"):
        yield name, lambda name=name: importlib.import_module(name + "_cases").run(Scenario)
    for name in ("factories", "frames", "layers", "outputs", "pacing", "pads", "resources", "stream"):
        module = "native_" + name
        yield module, lambda module=module: getattr(importlib.import_module(module), module)(Scenario)
    yield "vectors", headless_vectors.run


if __name__ == "__main__":
    if not __debug__ or len(sys.argv) < 2 or not Path("table-sizes").is_file():
        raise SystemExit("Use headless.py with Python assertions enabled")
    failed = []
    for name, run in groups():
        try:
            run()
        except Exception:
            failed.append(name)
            print(f"FAIL {name}", file=sys.stderr, flush=True)
            traceback.print_exc()
    if failed:
        raise SystemExit(f"Failed {len(failed)} groups: {', '.join(failed)}")
