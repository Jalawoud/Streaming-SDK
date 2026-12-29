"""Qualify the trusted native draw endpoint with a real offscreen device.

Example from the SDK root after building the ABI with --features compositor
    python -B abi/tests/peers/qualified_draw.py --lib-dir target/debug --driver hardware
    python -B abi/tests/peers/qualified_draw.py --lib-dir target/debug --driver software

Requires Python 3, a C11 compiler (CC, gcc or cl), and SDL2 + GL development
files on Linux. For a custom Linux build, --gl must match STREAMING_DRAW_GL.
The software and hardware controls are separate. No device fallback, desktop
capture, presentation, installer or isolated worker is involved.
"""
import argparse
import ctypes as c
import hashlib
import json
import multiprocessing
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile
import weakref


HERE = Path(__file__).resolve().parent
ABI = HERE.parents[1]
SDK_ROOT = ABI.parent
WIN = os.name == "nt"
DLL = ".dll" if WIN else ".so"
ABI_LIB = "streaming_abi.dll" if WIN else "libstreaming_abi.so"
sys.path.insert(0, str(ABI / "bindings/python"))
from streaming_sdk import SDK, SDKError, Status


def build(tmp, gl):
    package = tmp / "plugins"
    package.mkdir()
    (tmp / "data").mkdir()
    compiler = os.getenv("CC") or ("cl" if WIN and not shutil.which("gcc") else "gcc")
    msvc = Path(compiler).stem.lower() in {"cl", "clang-cl"}
    backend = "D3D11" if WIN else {"gl": "OPENGL", "gles": "GLES", "gl21": "GL21"}[gl]

    def shared(source, output, defines=(), graphics=False):
        include = SDK_ROOT / "client/include"
        if msvc:
            args = ["/nologo", "/std:c11", "/LD", "/W3", "/I" + str(include),
                    *("/D" + d for d in defines), source, "/link", "/OUT:" + str(output)]
            if graphics:
                args += ["d3d11.lib", "dxguid.lib"]
        else:
            args = ["-Wall", "-Wextra", "-Werror", "-pedantic", "-std=c11", "-shared",
                    "-I", include, "-static-libgcc" if WIN else "-fPIC",
                    *("-D" + d for d in defines), source, "-o", output]
            if graphics and WIN:
                args += ["-ld3d11", "-ldxguid"]
            elif graphics:
                lib = "glesv2" if gl == "gles" else "gl"
                args += shlex.split(subprocess.check_output(
                    ["pkg-config", "--cflags", "--libs", "sdl2", lib], text=True))
        subprocess.run([compiler, *args], cwd=tmp, check=True)

    draw = SDK_ROOT / "client/examples/draw"
    shared(draw / "plan.c", package / ("core.video-draw.plan" + DLL))
    shutil.copy(draw / "video-draw.plan.json", package)
    name = "core.video-draw.qualified"
    shared(HERE / "fixture/qualified_view.c", package / (name + DLL),
           ["EXPECTED_BACKEND=STREAMING_DRAW_" + backend])
    (package / "video-draw.qualified.json").write_text(json.dumps(dict(
        id=name, name="Crop on timer", version="1.0.0", contract="video-draw/1",
        claims=["picture.view"])), encoding="utf-8")
    shared(HERE / "fixture/qualified_draw.c", tmp / ("host" + DLL),
           ["TEST_GLES"] if gl == "gles" else [], graphics=True)


def function(lib, name, result, *arguments):
    proc = getattr(lib, name)
    proc.argtypes = list(arguments)
    proc.restype = result
    return proc


def exercise(tmp, abi, host, device):
    identity = dict(id="org.example.draw", version="1.0.0", bundled_plugins=str(tmp / "plugins"))
    config = dict(identity, private_data=str(tmp / "data"))
    roles = ["video-draw/1", "video-source/1"]
    decisions = []

    def authorize(method, data):
        assert method == "native.authorize"
        request = json.loads(data)
        # Rust canonicalizes an existing Windows package as a verbatim path.
        if WIN and request.get("bundled_plugins") == "\\\\?\\" + identity["bundled_plugins"]:
            request["bundled_plugins"] = identity["bundled_plugins"]
        contract = request["contract"]
        assert contract in roles and request == dict(identity, contract=contract)
        decisions.append(contract)
        return b"false" if contract == refused else b"true"

    class Owner:
        pass

    retired = []

    def bind(name, kind, address, size=0):
        owner = Owner()
        ep.bind_native_trusted(name, kind, c.c_void_p(address), size, owner=owner,
                               on_release=lambda: retired.append(name))
        return weakref.ref(owner)

    def rejected(method, value, code, diagnostic):
        try:
            ep.call_json(method, value)
        except SDKError as err:
            assert (err.code, str(err)) == (code, diagnostic), (err.code, str(err))
        else:
            raise AssertionError(f"{method} should have been rejected")

    def check_pixels(cropped):
        raw = (c.c_uint8 * (128 * 64 * 4))()
        assert host.test_pixels(raw)
        for y in range(64):
            for x in range(128):
                pos = 4 * (128 * y + x)
                green = cropped or (30 <= x < 98 and 14 <= y < 50)
                expected = [0, 255 if green else 0, 0]
                assert raw[pos:pos + 3] == expected, (x, y, expected, raw[pos:pos + 3])

    with abi.open("native", config, peer=authorize) as ep:
        call = ep.call_json
        display = bind("display", "draw.d3d11.device" if WIN else "draw.sdl.renderer", device)
        video = dict(contract=roles[0], format=1, width=128, height=64, fps=60)
        request = dict(video=video, renderer="display")
        for i, refused in enumerate(roles):
            rejected("draw.open", request, Status.FAILED,
                     "the host did not authorize native package execution")
            assert decisions == roles[:i + 1]
            decisions.clear()
        refused = None
        assert call("draw.open", request) is None and decisions == roles
        assert call("draw.count", None) == 2
        assert call("draw.effect_plan", None) == dict(scale=1, deband=8, dither=2)
        ep.unbind("display")
        assert display() is not None and retired == []
        print("PASS native draw.open count=2 plan=1,8,2 both grant denials and retained device")
        full = [0, 0, 1, 1]
        crop = [0.25, 0.25, 0.5, 0.5]
        assert call("draw.viewport", None) == [full, full]
        assert [call("draw.redraw", n) for n in [33333, 33334, 33334, 33335]] == [
            False, True, False, False]
        assert host.test_paint()
        check_pixels(False)
        if WIN:
            size = c.c_size_t()
            frame = host.test_frame(c.byref(size))
            texture = bind("back", "draw.d3d11.texture", host.test_back())
            short = bind("short", "draw.d3d11.frame", frame, size.value - 1)
            rejected("draw.d3d11", ["back", "short"], Status.FAILED, "D3D11 composition failed")
            ep.unbind("short")
            assert short() is None and retired == ["short"]
            check_pixels(False)
            storage = bind("frame", "draw.d3d11.frame", frame, size.value)
            assert call("draw.d3d11", ["back", "frame"]) is None
            ep.unbind("frame")
            ep.unbind("back")
            assert storage() is None and texture() is None and retired == ["short", "frame", "back"]
            print("PASS native draw.d3d11 short frame denied, original 8192 pixels preserved")
        else:
            assert call("draw.sdl", [dict(tags=[1, 0, 0, 0]), 1, 33334, 0]) is None
        check_pixels(True)
        assert call("draw.viewport", None) == [crop, full]
        assert call("draw.count", None) == 2
        op = "draw.d3d11" if WIN else "draw.sdl"
        print(f"PASS native {op} idle redraw false,true,false,false crop=0.25,0.25,0.5,0.5 "
              "green RGB 2448 -> 8192 checked every pixel")
        assert call("draw.reset", None) is None
        assert call("draw.viewport", None) == [full, full]
        assert call("draw.redraw", 33334) is True
        assert display() is not None and "display" not in retired
        assert call("draw.close", None) is None
        assert display() is None and retired.count("display") == 1
        rejected("draw.count", None, Status.INVALID, "open a compositor first")
    assert retired == (["short", "frame", "back", "display"] if WIN else ["display"])
    print("PASS native draw.reset full viewport and rearmed timer, draw.close refused reuse, "
          "resource retain and release once each")


def run(tmp, library, driver, gl):
    if WIN:
        # Retain the DLL search handles until all native sessions have closed.
        paths = [library.parent, Path(shutil.which("gcc") or sys.executable).parent]
        paths.extend(Path(p) for p in os.getenv("STREAMING_PEER_DLL_DIRS", "").split(os.pathsep) if p)
        dirs = [os.add_dll_directory(str(path.resolve())) for path in dict.fromkeys(paths)]
    else:
        os.environ.update(SDL_VIDEODRIVER="offscreen", EGL_PLATFORM="surfaceless",
                          SDL_RENDER_DRIVER="opengles2" if gl == "gles" else "opengl")
        if driver == "software":
            os.environ["LIBGL_ALWAYS_SOFTWARE"] = "1"
    abi = SDK(library)
    host = c.CDLL(str(tmp / ("host" + DLL)))
    function(host, "test_device", c.c_void_p, c.c_int)
    function(host, "test_paint", c.c_int)
    function(host, "test_pixels", c.c_int, c.c_void_p)
    function(host, "test_close", None)
    if WIN:
        function(host, "test_back", c.c_void_p)
        function(host, "test_frame", c.c_void_p, c.POINTER(c.c_size_t))
    try:
        device = host.test_device(int(driver == "hardware"))
        if not device:
            raise RuntimeError(f"requested {driver} adapter unavailable or different driver selected")
        exercise(tmp, abi, host, device)
    finally:
        host.test_close()
    if WIN:
        for directory in dirs:
            directory.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lib-dir", type=Path, required=True)
    parser.add_argument("--driver", choices=["hardware", "software"], required=True)
    parser.add_argument("--gl", choices=["gl", "gl21", "gles"], default="gl")
    args = parser.parse_args()
    if not __debug__:
        parser.error("assertions require running Python without -O")
    if WIN and args.gl != "gl":
        parser.error("--gl is valid only for the Linux compositor")
    library = (args.lib_dir / ABI_LIB).resolve(strict=True)
    digest = hashlib.sha256(library.read_bytes()).hexdigest()
    print(f"Native ABI {args.driver} {'d3d11' if WIN else args.gl} SHA256 {digest}", flush=True)
    with tempfile.TemporaryDirectory(prefix="compositor-") as root:
        tmp = Path(root).resolve()
        build(tmp, args.gl)
        # Windows holds loaded DLLs until the last owner exits.
        child = multiprocessing.get_context("spawn").Process(
            target=run, args=(tmp, library, args.driver, args.gl))
        child.start()
        child.join(90)
        if child.is_alive():
            child.kill()
            child.join()
            raise TimeoutError("offscreen test exceeded 90 s")
        if child.exitcode:
            raise SystemExit(f"offscreen test exited with status {child.exitcode}")


if __name__ == "__main__":
    main()
