"""Verify trusted input policy, signed client package and synthetic records.

Run with Python 3 and an all-feature ABI. Uses only temporary local pins,
the SDK's test providers, a C11 compiler (CC, gcc or cl) and OpenSSL.
The output endpoint has no permission callback. desktop.event converts
values and the only recipient is the device-free C test library.
"""
import argparse
from contextlib import ExitStack
import ctypes as c
from hashlib import sha256
import json
import multiprocessing
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile


HERE = Path(__file__).resolve().parent
ABI = HERE.parents[1]
MODULES = ABI.parent / "modules"
WIN = os.name == "nt"
DLL = ".dll" if WIN else ".so"
ABI_LIB = "streaming_abi.dll" if WIN else "libstreaming_abi.so"
sys.path[:0] = [str(ABI / "bindings/python"), str(MODULES)]
from publish import publish
from streaming_sdk import SDK, SDKError, Status


def compile_fixture(root, name, source, symbol):
    compiler = os.getenv("CC") or ("cl" if WIN and not shutil.which("gcc") else "gcc")
    out = root / (name + DLL)
    headers = [ABI.parent / "client/include", MODULES / "client/input"]
    if Path(compiler).stem.lower() in {"cl", "clang-cl"}:
        flags = ["/nologo", "/std:c11", "/LD", "/W3", *("/I" + str(p) for p in headers),
                 source, "/link", "/OUT:" + str(out)]
        if symbol == "streaming_input_policy_v1":
            flags.append("/EXPORT:" + symbol)
    else:
        flags = ["-Wall", "-Wextra", "-Werror", "-pedantic", "-shared", "-std=c11",
                 *("-I" + str(p) for p in headers), source, "-o", out]
        flags += ["-Wl,--export-all-symbols", "-static-libgcc"] if WIN else ["-fPIC"]
    subprocess.run([compiler, *flags], cwd=root, check=True)
    return out


def signed_client(abi, keys, root):
    mapper = compile_fixture(root, "mapper", HERE / "fixture/qualified_input.c",
                             "streaming_get_media_v1")
    policy = compile_fixture(root, "policy", MODULES / "client/input/tests/custom.c",
                             "streaming_input_policy_v1")
    keyboard = root / "keys.json"
    keyboard.write_bytes(b"[[4,66]]")
    package = root / "input.bin"
    subprocess.run([sys.executable, "-B", MODULES / "pack-input.py", package,
                    "--desktop", mapper, "--keys", keyboard], check=True)
    key = root / "fixture.pem"
    subprocess.run(["openssl", "genpkey", "-algorithm", "Ed25519", "-out", key], check=True)
    der = subprocess.check_output(["openssl", "pkey", "-in", key, "-pubout", "-outform", "der"])
    expected = {"client.input.policy": ("client-input-policy/1", policy),
                "client.input.devices": ("client-input/1", package)}
    sources = {m: dict(repository=str(root / m), key=der[-32:].hex(), native=True)
               for m in expected}
    Path(os.environ["STREAMING_MODULES"]).write_text(json.dumps(sources), encoding="utf-8")
    with keys.share("client_input_package") as devices, keys.share("client_input_policy") as rules, \
            abi.open("updates", {}, services=[devices, rules]) as updates:
        items = json.loads(updates.call("inventory"))
        assert {item["id"]: item["contract"] for item in items} == {
            name: contract for name, (contract, _) in expected.items()}
        target = json.loads(updates.call("target"))
        for item in items:
            name = item["id"]
            assert item["target"] == target
            binary = expected[name][1]
            publish(root / name, key, binary, name, item["contract"], target, "2.0.0")
            result = updates.call_json("execute", dict(id=name, action="update"))
            assert result == dict(id=name, version="2.0.0", status="selected")
            # Component grants enable validated updates, never arbitrary extraction.
            try:
                updates.call("selected_bytes", json.dumps(name).encode())
            except SDKError as err:
                assert (err.code, str(err)) == (Status.INVALID, "unknown application module")
            else:
                raise AssertionError("update grant exposed private module bytes")
    print("PASS client_input_package and client_input_policy signed selections, raw extraction refused")
    assert keys.call_json("vk", 4) == 66 and keys.call_json("vk", 5) is None
    name = "core.sdl-desktop"
    record = keys.call_json("package.provider", name)
    payload = keys.call("package.provider_bytes", json.dumps(name).encode())
    member = record["path"]
    if WIN and member.startswith("\\\\?\\" + str(root) + "\\"):
        member = member[4:]
    path = Path(member).resolve()
    assert path.is_relative_to(root) and path.read_bytes() == payload == mapper.read_bytes()
    assert record["version"] == "2.0.0" and record["size"] == len(payload)
    assert keys.call_json("package.provider", "core.sdl-gamepad") is None
    assert keys.call("package.provider_bytes", b'"core.sdl-gamepad"') == b""
    print("PASS signed package scancode 4 -> 66, 5 omitted, exact mapper bytes and absent gamepad")
    return payload


def mapped_keys(abi, root, payload):
    plugins = root / "plugins"
    plugins.mkdir()
    data = root / "data"
    data.mkdir()
    role = "desktop-input/1"
    identity = dict(id="org.example.keys", version="1.0.0", bundled_plugins=str(plugins))
    # The custom app explicitly binds the bytes obtained through the desktop
    # member API. No stock provider identity or automatic replacement is assumed.
    descriptor = dict(id="core.desktop-input.qualified", name="Test keys", version="2.0.0",
                      contract=role, claims=["input.keys"])
    (plugins / (descriptor["id"] + DLL)).write_bytes(payload)
    (plugins / "desktop-input.qualified.json").write_text(json.dumps(descriptor), encoding="utf-8")

    def authorize(method, raw):
        request = json.loads(raw)
        # Preserve every component of the private package's canonical path.
        if WIN and request.get("bundled_plugins") == "\\\\?\\" + identity["bundled_plugins"]:
            request["bundled_plugins"] = identity["bundled_plugins"]
        assert method == "native.authorize" and request == dict(identity, contract=role)
        return b"true"

    with abi.open("native", dict(identity, private_data=str(data)), peer=authorize) as endpoint:
        call = endpoint.call_json
        assert call("media.open", dict(contract=role)) == 1
        key = dict(kind=1, code=4, modifiers=2, width=128, height=64)
        down = dict(kind=1, modifiers=2, x=66, y=1)
        assert call("media.desktop", key) == [down]
        assert call("media.desktop", key) == []
        assert call("media.desktop", dict(key, kind=2)) == [dict(down, y=0)]
        assert call("media.desktop", dict(key, code=5)) is None
        assert call("media.desktop", key) == [down]
        assert call("media.reset", None) is None
        assert call("media.desktop", key) == [down]
        assert call("media.close", None) is None
    print("PASS native media.desktop signed key 4 -> 66, duplicate suppressed, release, delegate and reset")


def policy(keys):
    assert keys.call("policy.prepare") == b""
    call = keys.call_json
    assert call("policy.disconnect", 1) is True and call("policy.disconnect", 0x330) is False
    print("PASS policy.disconnect 1 true, 0x330 false")
    frame = dict(buttons=4096, mapped=4096, held_ns=800000000, lx=7000, ly=-7000,
                 enabled=True, mouse=False)
    assert call("policy.controller", frame) == dict(x=7, y=-7, hold=False, mouse=True,
                                                  left=False, right=False, stats=False)
    print("PASS policy.controller held 800ms -> 7,-7 mouse true")
    assert call("policy.shortcut", ord("z")) == ord("m")
    assert call("policy.shortcut", ord("x")) is None
    print("PASS policy.shortcut z -> m, x unbound")
    assert call("policy.button", dict(which=1, swap=True)) == 4
    assert call("policy.button", dict(which=1, swap=False)) is None
    print("PASS policy.button 1 swapped -> 4, unswapped ignored")
    assert call("policy.wheel", dict(value=9, reverse=False)) == 8
    assert call("policy.wheel", dict(value=9, reverse=True)) == 0
    print("PASS policy.wheel 9 -> 8, reversed ignored")
    for low, high, ms, expected in [(20, 40, 200, (21, 41, 200)), (0, 40, 500, (0, 41, 250)),
                                    (0, 0, 0, (0, 0, 0))]:
        result = call("policy.motors", dict(kind=5, low=low, high=high, duration_ms=ms))
        assert result == dict(low=expected[0], high=expected[1], duration_ms=expected[2])
    print("PASS policy.motors 20,40 -> 21,41, local 200/250ms caps and zero channels preserved")
    samples = struct.pack("<6h", 1, 2, 3, 0, 0, 0)
    assert keys.call("policy.waveform", struct.pack("<I", 42) + samples) == struct.pack(
        "<6h", 2, 3, 5, 0, 0, 0)
    assert keys.call("policy.waveform", struct.pack("<I", 43) + samples) == samples
    print("PASS policy.waveform sequence 42 changed stereo codes, sequence 43 and silence preserved")


class Event(c.Structure):
    _fields_ = [("kind", c.c_uint8), ("down", c.c_uint8), ("code", c.c_uint16),
                ("x", c.c_int32), ("y", c.c_int32)]


def desktop(abi, keys, root):
    image = compile_fixture(root, "observer", MODULES / "device-output/tests/desktop.c",
                            "streaming_desktop_input_v1")
    observer = c.CDLL(str(image)).streaming_desktop_input_v1
    observer.argtypes = [c.POINTER(Event)]
    observer.restype = c.c_uint32
    assert c.sizeof(Event) == 12
    with abi.open("output", {}) as output, ExitStack() as stack:
        host = stack.enter_context(keys.share("host_input"))
        client = stack.enter_context(keys.share("client_input"))
        modules = dict(module_desktop=("host.input.desktop", "desktop-input/1"),
                       module_pointer=("host.input.pointer", "pointer-output/1"))
        if WIN:
            modules["module_vhf"] = ("host.input.controller", "vhf-port/1")
        services = [host, *(stack.enter_context(output.share(name)) for name in modules)]
        with abi.open("updates", {}, services=services) as updates:
            assert {(item["id"], item["contract"]) for item in json.loads(updates.call("inventory"))} == {
                ("host.input.devices", "vk-hid-evdev/1"), *modules.values()}
        with abi.open("updates", {}, services=[client]) as updates:
            item, = json.loads(updates.call("inventory"))
            assert (item["id"], item["contract"], item["target"]) == (
                "client.input.devices", "sdl-vk/1", "any")
        try:
            abi.open("updates", {}, services=[client, host]).close()
        except SDKError as err:
            assert (err.code, str(err)) == (Status.INVALID, "mixed client and host update grants")
        else:
            raise AssertionError("mixed grants accepted")
        print("PASS keymap host_input and client_input grants, exact output inventory",
              ",".join(modules), "mixed grants refused")
        events = [
            ("key", dict(code=65, down=True), Event(0, 1, 65), 1),
            ("button", dict(code=5, down=True), Event(1, 1, 5), 1),
            ("motion", dict(x=-12, y=34), Event(2, 0, 0, -12, 34), 1),
            ("wheel", dict(x=-120, y=120), Event(3, 0, 0, -120, 120), 2),
        ]
        for name, fields, expected, accepted in events:
            record = output.call_json("desktop.event", dict(kind=name, **fields))
            event = Event(**record)
            assert bytes(event) == bytes(expected)
            assert observer(c.byref(event)) == accepted
            print(f"PASS desktop.event {name} 12-byte record, no-op provider accepted {accepted}")
        assert observer(c.byref(Event(0, 1, 66))) == 0
        assert observer(c.byref(Event(3, 0, 0, 120, 120))) == 1


def run(root, library):
    if WIN:
        paths = [library.parent, Path(shutil.which("gcc") or sys.executable).parent]
        paths.extend(Path(p) for p in os.getenv("STREAMING_PEER_DLL_DIRS", "").split(os.pathsep) if p)
        dirs = [os.add_dll_directory(str(path.resolve())) for path in dict.fromkeys(paths)]
    pins = root / "modules.json"
    pins.write_bytes(b"{}")
    os.environ["STREAMING_MODULES"] = str(pins)
    abi = SDK(library)
    with abi.open("keymap", {}) as keys:
        payload = signed_client(abi, keys, root)
        policy(keys)
        mapped_keys(abi, root, payload)
        desktop(abi, keys, root)
    try:
        keys.call("policy.prepare")
    except RuntimeError as err:
        assert str(err) == "endpoint is closed"
    else:
        raise AssertionError("closed keymap still active")
    print("PASS keymap opened and closed, reuse refused, no OS input or feedback submitted")
    if WIN:
        for directory in dirs:
            directory.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lib-dir", type=Path, required=True)
    args = parser.parse_args()
    if not __debug__:
        parser.error("assertions require running Python without -O")
    library = (args.lib_dir / ABI_LIB).resolve(strict=True)
    print("Input ABI SHA256", sha256(library.read_bytes()).hexdigest(), flush=True)
    with tempfile.TemporaryDirectory(prefix="inputs-") as directory:
        # The signed policy is pinned for the child process lifetime.
        child = multiprocessing.get_context("spawn").Process(
            target=run, args=(Path(directory).resolve(), library))
        child.start()
        child.join(90)
        if child.is_alive():
            child.kill()
            child.join()
            raise TimeoutError("input test exceeded 90 s")
        if child.exitcode:
            raise SystemExit(f"input test exited with status {child.exitcode}")


if __name__ == "__main__":
    main()
