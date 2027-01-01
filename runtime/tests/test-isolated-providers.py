"""Compare real independent provider libraries in native mode and SDK User workers.

Run against the Linux or Windows GNU backend executable with SDL2 development files:
python3 test-isolated-providers.py PATH/streaming-client[.exe]
All fixture files and bindings live in a disposable portable package. No display,
paired host, controller, audio device or sockets are needed by the providers.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time

SDK = Path(__file__).resolve().parents[2]
windows = os.name == "nt"


def noninteractive_station():
    # --headless selects a fixture without SDL imports. Windows selects the
    # dispatcher independently from the visibility of the window station.
    import ctypes
    from ctypes import wintypes

    user = ctypes.WinDLL("user32", use_last_error=True)
    user.GetProcessWindowStation.restype = wintypes.HANDLE
    query = user.GetUserObjectInformationW
    query.argtypes = [wintypes.HANDLE, ctypes.c_int, wintypes.LPVOID, wintypes.DWORD,
                      ctypes.POINTER(wintypes.DWORD)]
    flags = (wintypes.DWORD * 3)()  # USEROBJECTFLAGS
    if not query(user.GetProcessWindowStation(), 1, flags, ctypes.sizeof(flags), None):
        raise ctypes.WinError(ctypes.get_last_error())
    return not flags[2] & 1  # WSF_VISIBLE


def build(plugins, source, owner, *flags):
    library = plugins / (owner + (".dll" if windows else ".so"))
    shared = ["-static-libgcc", "-Wl,--no-undefined"] if windows else ["-fPIC", "-Wl,-z,defs"]
    subprocess.run([os.environ.get("CC", "gcc" if windows else "cc"), "-std=c11", "-shared",
                    *shared, "-Wall", "-Wextra", "-Werror", "-I", SDK / "client/include",
                    SDK / "runtime/native/tests" / source, *flags, "-o", library], check=True)
    return library


def install(plugins, source, suffix, slots, *flags):
    owner = "core." + slots[0] + "." + suffix
    library = build(plugins, source, owner, *flags)
    for slot in slots:
        binding = {"id": f"core.{slot}.{suffix}", "contract": slot + "/1", "name": slot}
        if slot != slots[0]:
            binding["library"] = owner
        (plugins / (slot + ".json")).write_text(json.dumps(binding))
    return library


def expected_planar(width, height, count, stacked=False):
    before, after = hashlib.sha256(), hashlib.sha256()
    pixels = width * height
    chroma = b"\x80" * (pixels // 2)
    for y in range(16, 16 + count):
        rest = bytes([y]) * (pixels - 3)
        prefix = (y + 1, y + 3, y ^ 31) if stacked else (y + 1, y, y)
        for digest, first in ((before, (y, y, y)), (after, prefix)):
            digest.update(bytes(first))
            digest.update(rest)
            digest.update(chroma)
    return [before.hexdigest(), after.hexdigest()]


def process_rss_kib(pid):
    """Sample only the test player's process tree. Shared pages count per process."""
    pending, visited, total = [str(pid)], set(), 0
    while pending:
        current = pending.pop()
        if current in visited:
            continue
        visited.add(current)
        proc = Path("/proc") / current
        try:
            status = (proc / "status").read_text()
            rss = re.search(r"^VmRSS:\s+(\d+) kB", status, re.MULTILINE)
            if rss:
                total += int(rss.group(1))
            for children in (proc / "task").glob("*/children"):
                try:
                    pending.extend(children.read_text().split())
                except FileNotFoundError:
                    pass
        except (FileNotFoundError, ProcessLookupError):
            pass
    return total


def windows_counters(player):
    """Read only the backend handle Popen already owns. Workers are excluded."""
    import ctypes as c
    from ctypes import wintypes as w

    class Counters(c.Structure):
        _fields_ = [("cb", w.DWORD), ("PageFaultCount", w.DWORD),
                    ("PeakWorkingSetSize", c.c_size_t), ("WorkingSetSize", c.c_size_t),
                    ("QuotaPeakPagedPoolUsage", c.c_size_t), ("QuotaPagedPoolUsage", c.c_size_t),
                    ("QuotaPeakNonPagedPoolUsage", c.c_size_t), ("QuotaNonPagedPoolUsage", c.c_size_t),
                    ("PagefileUsage", c.c_size_t), ("PeakPagefileUsage", c.c_size_t)]

    handle = getattr(player, "_handle", None)
    if handle is None:
        return lambda: 0, lambda: []
    process = w.HANDLE(int(handle))
    kernel = c.WinDLL("kernel32")
    memory = getattr(kernel, "K32GetProcessMemoryInfo", None)
    times = getattr(kernel, "GetProcessTimes", None)
    if memory:
        memory.argtypes = [w.HANDLE, c.POINTER(Counters), w.DWORD]
        memory.restype = w.BOOL
    if times:
        times.argtypes = [w.HANDLE] + [c.POINTER(w.FILETIME)] * 4
        times.restype = w.BOOL

    def peak_kib():
        info = Counters(cb=c.sizeof(Counters))
        if memory and memory(process, c.byref(info), info.cb):
            return info.PeakWorkingSetSize // 1024
        return 0

    def cpu():
        def seconds(t):
            return ((t.dwHighDateTime << 32) | t.dwLowDateTime) / 10_000_000

        created, exited, system, user = (w.FILETIME() for _ in range(4))
        if times and times(process, created, exited, system, user):
            return [f"backend-only user/system CPU {seconds(user):.3f}/{seconds(system):.3f} s,"]
        return []

    return peak_kib, cpu


def measure_planar(exe, root, env, isolated, stacked=False):
    """Whole-process costs include startup, hashing and process shutdown."""
    clip = root / "hd-units"
    count = 120
    clip.write_bytes(b"".join(bytes([0, 0, 0, 5, 0, 0, 1, 0x65, y])
                              for y in range(16, 16 + count)))
    command = [exe, "video-fixture", clip, "--mode=1920x1080x60", "--profile=h264",
               "--planar-only"]
    peak = 0
    with tempfile.TemporaryFile(mode="w+t") as output:
        if not windows:
            import resource
            start = resource.getrusage(resource.RUSAGE_CHILDREN)
        wall = time.monotonic()
        with subprocess.Popen(command, cwd=root, env=env, stdout=output,
                              stderr=subprocess.STDOUT) as player:
            try:
                if windows:
                    peak_kib, cpu = windows_counters(player)
                while player.poll() is None:
                    peak = max(peak, peak_kib() if windows else process_rss_kib(player.pid))
                    if time.monotonic() - wall > 60:
                        raise TimeoutError("HD planar fixture did not finish")
                    time.sleep(.005)
            finally:
                if player.poll() is None:
                    player.kill()
        elapsed = time.monotonic() - wall
        if windows:
            usage = cpu()
            if peak:
                usage.append(f"backend-only peak working set {peak} KiB,")
        else:
            end = resource.getrusage(resource.RUSAGE_CHILDREN)
            usage = [f"child user/system CPU {end.ru_utime - start.ru_utime:.3f}/"
                     f"{end.ru_stime - start.ru_stime:.3f} s,"]
            if peak:
                usage.append(f"sampled tree RSS peak {peak} KiB,")
        output.seek(0)
        log = output.read()
    assert player.returncode == 0, log
    assert ("independent SDK User media worker" in log) == isolated, log
    assert f"access units {count}, decoded {count}, no presentation" in log, log
    digests = re.findall(r"SHA-256: ([0-9a-f]{64})", log)
    assert digests == expected_planar(1920, 1080, count, stacked), log
    # Count all frame-loop traffic including the short access unit, headers,
    # metadata, the extra empty decoder read, and the sparse filter update.
    totals = re.search(r"media IPC totals: (\d+) exchanges, (\d+) sent, (\d+) received", log)
    assert totals, log
    calls, sent, received = map(int, totals.groups())
    frame = 1920 * 1080 * 3 // 2
    if isolated:
        # A wrapper also sends its modified picture, calls its neighbor and
        # receives the neighbor result, all within the same frame deadline.
        # The last unwrapped filter may receive one dedicated read-only
        # mapping instead of another full picture on the control channel.
        mapped = f"[filter] shared read-only input ({frame} bytes)" in log
        full = (5 if stacked else 2) - int(mapped)
        setup = calls - (6 if stacked else 4) * count
        # The offer itself has one acknowledgement even if an OS cannot
        # map the handle and the worker stays on the ordinary byte path.
        assert setup == 1 if mapped else setup in (0, 1), log
        overhead = 16384 if stacked else 8192
        assert full * frame * count < sent + received < (full * frame + overhead) * count, log
    else:
        assert (calls, sent, received) == (0, 0, 0), log
    transferred = (sent + received) // count
    label = "stack 1080p" if stacked else "1080p"
    print("isolated" if isolated else "native", f"{label} YUV420p8 x{count}, SHA-256 verified",
          f"wall {elapsed * 1000:.1f} ms ({elapsed * 1000 / count:.2f} ms/frame),",
          *usage,
          f"{transferred} measured IPC bytes/frame, {calls // count} exchanges/frame")


def run(player, root, headless, measure, bindings, measure_stack=False, rgba=False):
    plugins = root / "core-plugins"
    plugins.mkdir()
    exe = shutil.copy2(player, root)
    if windows:
        for name in ("SDL2.dll", "SDL3.dll", "libiconv-2.dll"):
            runtime = player.parent / name
            if runtime.is_file():
                shutil.copy2(runtime, root)
    (root / "portable.dat").touch()
    stream = install(plugins, "isolated_stream.c", "exchange",
                     ["host-provider", "session-provider", "audio-output", "data-output"])
    api = ["-DSTREAMING_FIXTURE_API"] if bindings else []
    if headless:
        planar = install(plugins, "planar_provider.c", "planar",
                         ["video-decode", "video-filter"], "-DSTREAMING_FIXTURE_HEADLESS", *api)
    else:
        sdl = subprocess.check_output(
            ["pkg-config", "--cflags-only-I", "--libs-only-L", "sdl2"], text=True).split()
        planar = install(plugins, "planar_provider.c", "planar",
                         ["video-decode", "video-filter", "video-render"],
                         "-DSTREAMING_FIXTURE_SDL", "-DSDL_MAIN_HANDLED", *api, *sdl, "-lSDL2")
    clip = root / "units"
    clip.write_bytes(b"".join(bytes([0, 0, 0, 5, 0, 0, 1, 0x65, y]) for y in range(16, 21)))
    hashes = {lib: hashlib.sha256(lib.read_bytes()).hexdigest() for lib in (stream, planar)}
    if rgba:
        sample = SDK / "client/examples/render"
        renderer = build(plugins, sample / "pixels.c", "core.video-render.pixels")
        shutil.copy2(sample / "video-render.pixels.json", plugins)
        hashes[renderer] = hashlib.sha256(renderer.read_bytes()).hexdigest()
    for library, digest in hashes.items():
        print(library.name, digest)
    env = dict(os.environ, HOME=str(root), XDG_CONFIG_HOME=str(root / "config"),
               XDG_DATA_HOME=str(root / "data"), SDL_AUDIODRIVER="dummy", SDL_VIDEODRIVER="dummy")
    if windows:
        env.update(APPDATA=str(root / "roaming"), LOCALAPPDATA=str(root / "local"),
                   PATH=str(player.parent) + os.pathsep + env.get("PATH", ""))
    wrapper = build(plugins, "isolated_stack.c", "core.video-filter.front")
    front = plugins / "video-filter.front.json"
    front_disabled = plugins / "video-filter.front.disabled"
    back = plugins / "video-filter.json"
    back_disabled = plugins / "video-filter.disabled"
    profile = json.loads(back.read_text())
    profile.update(version="1.4.0", source="https://github.com/example/planar",
                   claims={"video-filter": "stackable"})
    if bindings:
        decoder = plugins / "video-decode.json"
        codec = json.loads(decoder.read_text())
        codec.update(version="1.1.0", source="https://github.com/example/codec",
                     provides={"levels": "2.1.0"})
        decoder.write_text(json.dumps(codec))
        profile.update(dependencies={codec["source"]: "^1"})
    back.write_text(json.dumps(profile))
    front.write_text(json.dumps({"id": "core.video-filter.front", "contract": "video-filter/1",
                                 "name": "Wrapper", "version": "1.0.0",
                                 "source": "https://github.com/example/wrapper",
                                 "claims": {"video-filter": "stackable"},
                                 "optionalDependencies": {profile["source"]: "^1"}}))
    front.rename(front_disabled)
    hashes[wrapper] = hashlib.sha256(wrapper.read_bytes()).hexdigest()
    print(wrapper.name, hashes[wrapper])
    expected = None
    for isolated in (False, True):
        if isolated:
            env.pop("STREAMING_CORE_SANDBOX", None)
        else:
            env["STREAMING_CORE_SANDBOX"] = "off"

        def command(*args, failure=None):
            result = subprocess.run([exe, *args], cwd=root, env=env, capture_output=True,
                                    text=True, timeout=30)
            assert (result.returncode == 0 if failure is None else
                    result.returncode > 0 and failure in result.stderr), result
            assert ("independent SDK User media worker" in result.stderr) == isolated, result
            assert ("native core plugins have full client access" in result.stderr) != isolated, result
            return result

        for library, digest in hashes.items():
            assert hashlib.sha256(library.read_bytes()).hexdigest() == digest
        checked = command("plugins", "check-media")
        planar_only = headless and not rgba
        assert f"checked {6 if planar_only else 7}" in checked.stdout, checked
        if isolated and headless and windows:
            assert ("headless media dispatcher" in checked.stderr) == noninteractive_station(), checked
        discovery = command("discover")
        assert json.loads(discovery.stdout) == {"hosts": [{"name": "Room", "address": "demo:7"}]}
        session = command("stream", "demo:7", "room", "--channels=300")
        for slot in ("host-provider", "session-provider", "audio-output", "data-output"):
            assert f"opened core.{slot}.exchange" in session.stderr, session
        assert "exchange failed" not in session.stderr, session
        video = ["video-fixture", clip, "--mode=256x256x60", "--profile=h264"]
        if planar_only:
            video.append("--planar-only")
        result = command(*video)
        totals = "no presentation" if planar_only else "submitted 5"
        assert f"access units 5, decoded 5, {totals}" in result.stdout, result
        if rgba:
            assert "opened core.video-render.pixels" in result.stderr, result
            print("isolated" if isolated else "native", "windowless renderer submitted 5 frames")
        digests = re.findall(r"SHA-256: ([0-9a-f]{64})", result.stdout)
        assert digests == expected_planar(256, 256, 5), result
        front_disabled.rename(front)
        if measure_stack:
            measure_planar(exe, root, env, isolated, stacked=True)
        variants = [digests]
        for installed in (True, False):
            if not installed:
                back.rename(back_disabled)
            stacked = command(*video)
            assert "opened core.video-filter.front" in stacked.stderr, stacked
            assert ("opened core.video-filter.planar" in stacked.stderr) == installed, stacked
            pair = re.findall(r"SHA-256: ([0-9a-f]{64})", stacked.stdout)
            assert len(pair) == 2 and pair[0] == digests[0] and pair[1] != pair[0], stacked
            assert pair not in variants, stacked
            variants.append(pair)
        back_disabled.rename(back)
        front.rename(front_disabled)
        if isolated:
            assert variants == expected
        else:
            expected = variants
        command(*video, "--decoder=hardware",
                failure="does not satisfy the requested decoder policy")
        print("isolated" if isolated else "native", "discovery, handoff, synchronous stream I/O,",
              "data, custom audio, clock, decoder policy and planar frame hashes passed", *digests)
        print("  optional stack filtered hashes (both, wrapper alone)", *(p[1] for p in variants[1:]))
        if measure:
            measure_planar(exe, root, env, isolated)
        if bindings:
            # The approved alias resolves inside the same image. Identical
            # bytes in a separate installation must not grant a native table.
            foreign = plugins / (profile["id"] + planar.suffix)
            shutil.copy2(planar, foreign)
            assert hashlib.sha256(foreign.read_bytes()).hexdigest() == hashes[planar]
            separate = dict(profile)
            del separate["library"]
            back.write_text(json.dumps(separate))
            if isolated:
                command(*video, failure="different library cannot cross the worker boundary")
            else:
                result = command(*video)
                assert re.findall(r"SHA-256: ([0-9a-f]{64})", result.stdout) == digests
            back.write_text(json.dumps(profile))
            foreign.unlink()
            print("  same-image API table verified, foreign installation",
                  "denied" if isolated else "trusted")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run this test with Python assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("player", type=Path)
    parser.add_argument("--work-parent", type=Path, help="place the temporary package here")
    parser.add_argument("--headless", action="store_true",
                        help="no SDL provider imports, for noninteractive Windows stations")
    parser.add_argument("--rgba", action="store_true",
                        help="test the windowless renderer with a trusted dummy display and --headless")
    parser.add_argument("--measure", action="store_true",
                        help="measure 120 offscreen HD frames (Linux or Windows, with --headless)")
    parser.add_argument("--measure-stack", action="store_true",
                        help="measure a nested filter and wrapper (Linux or Windows, with --headless)")
    parser.add_argument("--bindings", action="store_true",
                        help="test versioned same-image API tables and foreign-table denial")
    args = parser.parse_args()
    if args.rgba and (not args.headless or args.measure or args.measure_stack):
        parser.error("--rgba requires --headless and a separate run from planar measurement")
    if (args.measure or args.measure_stack) and (
            not args.headless or not (windows or sys.platform.startswith("linux"))):
        parser.error("measurement requires --headless on Linux or Windows")
    with tempfile.TemporaryDirectory(dir=args.work_parent) as tmp:
        run(args.player.resolve(), Path(tmp).resolve(), args.headless, args.measure,
            args.bindings, args.measure_stack, args.rgba)
