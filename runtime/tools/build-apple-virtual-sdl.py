"""Build a private SDL 2.32.10 archive for interactive App Sandbox helpers.

Use the SDL tree from sdl2-sys 0.39.0. Never edit the Cargo registry.
"""
import argparse
from pathlib import Path
import shutil
import subprocess

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("source", type=Path)
parser.add_argument("output", type=Path)
args = parser.parse_args()
source = args.output.resolve() / "source"
build = source.parent / "build"
if source.exists():
    raise SystemExit("choose an empty output directory")
shutil.copytree(args.source, source)
cmake = source / "CMakeLists.txt"
text = cmake.read_text()
start = text.index("    file(GLOB MFI_JOYSTICK_SOURCES")
end = text.index("    set(HAVE_SDL_JOYSTICK TRUE)", start)
# Only the virtual backend. Do not discover USB, GameController or IOKit devices.
text = text[:start] + "    # App Sandbox build, virtual only\n" + text[end:]
text = text.replace('dep_option(SDL_VIRTUAL_JOYSTICK    "Enable the virtual-joystick driver" ON SDL_HIDAPI OFF)',
                    'set(SDL_VIRTUAL_JOYSTICK ON)')
cmake.write_text(text)
joystick = source / "src/joystick/SDL_joystick.c"
text = joystick.read_text()
if text.count("&SDL_IOS_JoystickDriver,") != 1:
    raise SystemExit("unexpected SDL Apple driver table")
joystick.write_text(text.replace("&SDL_IOS_JoystickDriver,", "/* virtual devices only */"))
# The helper's strong definitions implement virtual audio and sensor queries.
# Keep SDL's internal jump table intact and make its public wrappers overridable.
api = source / "src/dynapi/SDL_dynapi.c"
text = api.read_text()
start = text.index("/* Public API functions to jump into the jump table. */")
i = text.index("    rc SDLCALL fn params", start)
api.write_text(text[:i] + "    __attribute__((weak)) rc SDLCALL fn params" + text[i+len("    rc SDLCALL fn params"):])
subprocess.run(["cmake", "-S", source, "-B", build, "-DCMAKE_BUILD_TYPE=Release",
                "-DSDL_SHARED=OFF", "-DSDL_STATIC=ON", "-DSDL_TEST=OFF", "-DSDL_TESTS=OFF",
                "-DSDL_HIDAPI=OFF", "-DSDL_HIDAPI_JOYSTICK=OFF", "-DSDL_HAPTIC=OFF",
                "-DSDL_SENSOR=OFF", "-DSDL_VIDEO=OFF", "-DSDL_RENDER=OFF", "-DSDL_AUDIO=OFF",
                "-DSDL_POWER=OFF","-DSDL_FILESYSTEM=OFF","-DSDL_JOYSTICK=ON"], check=True)
config = next(build.rglob("SDL_config.h")).read_text()
if "#define SDL_JOYSTICK_VIRTUAL 1" not in config or any(
        "#define SDL_JOYSTICK_" + driver + " 1" in config for driver in ("IOKIT", "MFI", "HIDAPI")):
    raise SystemExit("expected virtual-only controllers")
subprocess.run(["cmake", "--build", build, "--target", "SDL2-static", "-j6"], check=True)
