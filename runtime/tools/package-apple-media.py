"""Build or pack an isolated Apple media provider. Never invoked by the player."""
from pathlib import Path
import argparse
import plistlib
import re
import shutil
import struct
import subprocess
import tempfile

SDK = Path(__file__).resolve().parents[2]

def build(output, *, virtual_sdl=None):
    interactive = virtual_sdl is not None
    parts = ("media", "input", "audio", "draw", "video", "stream")
    if interactive:
        parts += ("input_sdl",)
    flags = subprocess.check_output(["pkg-config", "--cflags", "sdl2"], text=True).split()
    flags += ["-DGL_SILENCE_DEPRECATION", "-DSTREAMING_APPLE_SURFACE_WORKER"] if interactive else ["-DSTREAMING_MEDIA_HEADLESS"]
    libs = ([str(Path(virtual_sdl).resolve()), "-framework", "Foundation", "-framework", "CoreFoundation", "-framework", "CoreServices", "-liconv"]
            + ["-framework", "OpenGL", "-framework", "IOSurface"]) if interactive else []
    subprocess.run(["clang++", "-std=c++17", "-O2",
                    "-I../client/include", "-Inative", *flags,
                    *(f"native/external/{part}_worker.cpp" for part in parts),
                    *libs, "-Wl,-export_dynamic", "-o", Path(output).resolve()],
                   cwd=SDK / "runtime", check=True)

def build_pacing(output):
    # Link the timing implementation into the helper. No SDL display, FFmpeg
    # decoder, host callback, or runtime-loaded package path is needed.
    flags = subprocess.check_output(
        ["pkg-config", "--cflags", "sdl2", "libavutil"], text=True).split()
    sources = ("core-vrr/worker.cpp", "core-vrr/plugin.cpp", "pacing.cpp",
               "qt-vrr/app/streaming/video/ffmpeg-renderers/pacer/vrr/vrrtimingcontroller.cpp")
    subprocess.run(["clang++", "-std=c++17", "-O2", "-DSTREAMING_EMBEDDED", "-Wl,-export_dynamic",
                    "-I../client/include", *flags, "native/external/pacing_worker.cpp",
                    *(f"../modules/client/{src}" for src in sources),
                    "-o", Path(output).resolve()], cwd=SDK / "runtime", check=True)


def package(worker, library, output, signer, *, identity=None, grants=None, bindings=()):
    owner = output.stem
    if not re.fullmatch(r"core\.[A-Za-z0-9.-]{1,59}", owner) or output.suffix != ".media":
        raise ValueError("expected core.ROLE.NAME.media")
    identity = identity or "local.streaming.media." + owner
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        app = root / "Media.app"
        contents = app / "Contents"
        binary = contents / "MacOS/worker"
        plugin = contents / "Frameworks/provider.dylib"
        for src, dst in [(worker, binary), (library, plugin)]:
            dst.parent.mkdir(parents=True)
            shutil.copyfile(src, dst)
            dst.chmod(0o700)
        info = contents / "Info.plist"
        metadata = dict(CFBundleExecutable="worker", CFBundlePackageType="APPL",
                        CFBundleVersion="1", CFBundleIdentifier=identity)
        if bindings:
            names = sorted(set(bindings) | {owner})
            if len(names) > 32 or not all(re.fullmatch(r"core\.[A-Za-z0-9.-]{1,59}", n) for n in names):
                raise ValueError("invalid binding list")
            metadata["StreamingBindings"] = names
        info.write_bytes(plistlib.dumps(metadata))
        ent = root / "app.plist"
        ent.write_bytes(plistlib.dumps({"com.apple.security.app-sandbox": True} if grants is None else grants))
        sign = ["codesign", "--force", "--sign", signer]
        subprocess.run([*sign, plugin], check=True)
        subprocess.run([*sign, "--entitlements", ent, app], check=True)
        subprocess.run(["codesign", "--verify", "--strict", "--deep", app], check=True)
        image = bytearray(b"TSMEDIA1")
        for file in (info, binary, plugin, contents / "_CodeSignature/CodeResources"):
            data = file.read_bytes()
            image += struct.pack("<I", len(data)) + data
        if len(image) > 64 << 20:
            raise ValueError("package exceeds 64 MiB")
        with output.open("xb") as f:
            f.write(image)

if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("library", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--sign", required=True)
    parser.add_argument("--virtual-sdl", type=Path, help="Include private CGL and virtual SDL adapters")
    parser.add_argument("--binding", action="append", default=[], help="Additional binding ID in this signed image")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        exe = Path(tmp) / "worker"
        if args.output.stem == "core.vrr" or args.output.stem.startswith("core.vrr."):
            build_pacing(exe)
        else:
            build(exe, virtual_sdl=args.virtual_sdl)
        package(exe, args.library, args.output, args.sign, bindings=args.binding)
