"""Build the four public binding consumers and their shared, headless fixtures."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys


SUITE = Path(__file__).resolve().parent
ABI = SUITE.parents[1]
SDK = ABI.parent
NATIVE = ABI / "src/native"
BINDINGS = ABI / "bindings"
WIN = os.name == "nt"
DLL = ".dll" if WIN else ".so"
EXE = ".exe" if WIN else ""
ABI_NAME = "streaming_abi.dll" if WIN else "libstreaming_abi.so"
FIXTURE = "peer_fixture.dll" if WIN else "libpeer_fixture.so"
TARGET = "x86_64-pc-windows-gnu" if WIN else "x86_64-unknown-linux-gnu"
STRICT = ["-Wall", "-Wextra", "-Werror", "-pedantic"]
C = ["gcc", "-std=c11", *STRICT]
SHARED = [*C, "-shared", *([] if WIN else ["-fPIC"]), "-I", SDK / "client/include"]


def compile_fixture(folder, ident, source, *args):
    base = Path(folder)
    base.mkdir(exist_ok=True)
    subprocess.run([*SHARED, *args, source, "-o", base / (ident + DLL)], check=True)
    return base


def provider(folder, manifest, ident, title, source, *args):
    base = compile_fixture(folder, ident, NATIVE / source, *args)
    role = manifest.split(".")[0]
    data = dict(id=ident, name=title, version="1.0.0", contract=role + "/1")
    if role == "desktop-input":
        data["claims"] = ["input.key.F8"]
    if role == "video-pacing":
        data["liveSettings"] = ["lead_us"]
        data["settings"] = [dict(key="lead_us", kind="integer", label="Lead",
                                 min=1, max=10000, default=9000)]
    (base / (manifest + ".json")).write_bytes(json.dumps(data).encode() + b"\n")


def fixtures():
    provider("hook-package", "session-hooks.current", "core.session-hooks.current",
             "Hook", "media/observations/fixture.c")
    provider("frames-package", "desktop-input.test", "core.desktop-input.test", "Mapper", "mapper.c")
    provider("frames-package", "video-decode", "core.video-decode.test", "Decoder", "decoder.c")
    provider("layer-package", "video-filter", "core.video-filter.test",
             "Layer", "media/layers/provider.c", "-DSCHEDULED")
    provider("pad-package", "controller-source", "core.controller-source.test",
             "Pads", "media/pads/fixture.c", "-DLEVEL=3")
    for package, role, title, mode in (("outputs", "audio", "Audio", 2), ("metered", "audio", "Audio", 8),
                                      ("outputs", "data", "Data", 4)):
        manifest = role + "-output.test"
        provider(package + "-package", manifest, "core." + manifest,
                 title, "media/outputs/fixture.c", f"-DMODE={mode}")
    for title, flags in (("Host", ["-DHOST"]), ("Session", [])):
        role = title.lower() + "-provider"
        provider("stream", role, "core." + role + ".example", title, "media/stream/provider.c",
                 f'-DROLE="{role}"', '-DTEST_LOG="stream.log"', *flags)
    provider("pacing-package", "video-pacing", "core.vrr", "Pacing", "graph.c", "-DREPLACEMENT")
    for package, folder, role, sample in (("plan", "draw", "video-draw", "plan"),
                                          ("plan", "decoder", "video-decode", "policy"),
                                          ("assist", "controllers", "controller-source", "assist")):
        src = SDK / "client/examples" / folder
        manifest = f"{role}.{sample}"
        base = compile_fixture(package + "-package", "core." + manifest, src / (sample + ".c"))
        dest = role if package == "assist" else manifest
        shutil.copyfile(src / (manifest + ".json"), base / (dest + ".json"))
    sizes = b"""#include "provider_extensions.h"
#include <stdio.h>
int main(void) {
    printf("%zu %zu\\n", sizeof(StreamingVideoLayerV2), sizeof(StreamingPadSourceExV2));
    return 0;
}
"""
    exe = Path.cwd() / ("sizes" + EXE)
    subprocess.run([*C, "-I", SDK / "client/include", "-x", "c", "-", "-o", exe],
                   input=sizes, check=True)
    Path("table-sizes").write_bytes(subprocess.check_output([exe]))

    portable = SDK / "host/portable"
    subprocess.run([*SHARED, "-I", portable / "include", portable / "tests/session_plugin.c",
                    "-o", "session" + DLL], check=True)
    if WIN:
        symbols = "-Wl,--out-implib,libpeer_fixture.dll.a"
    else:
        Path("slots.map").write_text("{ global: peer_slot; local: *; };\n")
        symbols = "-Wl,--version-script=slots.map"
    subprocess.run([*SHARED, "-DREPLACEMENT", "-I", portable / "include",
                    portable / "tests/session_plugin.c", SUITE / "fixture/slots.c",
                    NATIVE / "graph.c", NATIVE / "renderer.c", symbols, "-o", FIXTURE], check=True)


def consumers():
    # There is deliberately no static ABI archive in either link directory.
    root = Path.cwd()
    link = ["-L", root, "-lstreaming_abi", "-lpeer_fixture"]
    result = {}
    for name, compiler, suffix in (("C", C, "c"), ("C++", ["g++", "-std=c++17", *STRICT], "cpp")):
        path = root / ("consumer-" + suffix + EXE)
        subprocess.run([*compiler, "-I", ABI / "include", "-I", BINDINGS / "cpp",
                        SUITE / ("consumer." + suffix), *link, "-o", path], check=True)
        result[name] = [path]

    # This crate is just the binding. Linking the implementation could mask a
    # missing export or give one peer an independent SDK runtime.
    env = dict(os.environ, STREAMING_ABI_LIB_DIR=str(root), CARGO_INCREMENTAL="0")
    subprocess.run(["cargo", "build", "--locked", "--offline", "--no-default-features",
                    "--manifest-path", BINDINGS / "rust/Cargo.toml", "--target", TARGET,
                    "--target-dir", root / "rust", "-j", "3"], check=True, env=env)
    rust = root / ("consumer-rust" + EXE)
    binding = root / "rust" / TARGET / "debug/libstreaming_sdk.rlib"
    subprocess.run(["rustc", "--edition", "2024", "--target", TARGET, SUITE / "consumer.rs",
                    "--extern", f"streaming_sdk={binding}", "-L", f"native={root}", "-o", rust],
                   check=True, env=env)
    result["Rust"] = [rust]
    for name, (path,) in result.items():
        inspect = ["objdump", "-p"] if WIN else ["readelf", "-d"]
        imports = subprocess.check_output([*inspect, path]).lower()
        for library in (ABI_NAME, FIXTURE):
            marker = f"dll name: {library}" if WIN else f"[{library}]"
            if marker.encode() not in imports:
                raise RuntimeError(f"{name} has no shared import for {library}")
    result["Python"] = [sys.executable, "-B", SUITE / "consumer.py"]
    return result
