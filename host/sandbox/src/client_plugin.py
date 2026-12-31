# Fixed client adapter runtime. Never consult a package for library names,
# filesystem paths, environment, permissions or arguments. The caller sends
# one snapshot per descriptor, in order, before any RPC descriptors.
def client_plugin(kind, args):
    import socket
    pack = kind in ("effect-pack", "effect-translated")
    translator = kind == "effect-translated"
    if pack:
        kind = "effect"
    if kind not in ("timing", "timing-display", "media", "library", "draw", "effect", "audio-output"):
        raise ValueError("Unknown client adapter")
    channel = socket.socket(fileno=2)
    mounts = []

    def stage(tag, path):
        fd = descriptor(channel, tag)
        mounts.extend(["--perms", "0400", "--ro-bind-data", str(fd), path])

    # One fixed image per domain. Restricted workers cannot fall through
    # to a general image or load an extra package from a search path.
    images = {"effect": "/core-plugins/isolated-gpu-effect.so",
              "audio-output": "/core-plugins/isolated-audio-output.so"}
    stage(b"P", images.get(kind, "/core-plugins/provider.so"))
    if kind in ("timing", "timing-display"):
        stage(b"V", "/core-plugins/core.vrr.so")
    if kind == "timing-display":
        # A local property cache. There is no X server, socket or address.
        stage(b"X", "/core-plugins/libxcb.so.1")
    if kind in ("media", "draw", "effect", "timing", "timing-display"):
        stage(b"C", "/proc/self/cmdline")
    if pack:
        stage(b"R", "/resources/shaders.bin")
        mounts += ["--setenv", "STREAMING_SHADER_PACK", "/resources/shaders.bin"]
    if translator:
        stage(b"T", "/resources/translator.so")
        mounts += ["--setenv", "STREAMING_SHADER_TRANSLATOR", "/resources/translator.so"]
    channel.detach()
    if kind in ("draw", "effect"):
        mounts += client_runtime(Path(args[0]), pack and not translator)
        args = args[1:]
    elif kind in ("media", "audio-output"):
        mounts += client_runtime()
    at = args.index("--remount-ro")
    return args[:at] + mounts + args[at:]


def client_runtime(node=None, system_translator=False):
    cache = library_cache()
    # SDL2 can link libpulse directly. Its versioned helper is installed
    # beside libpulse in a private subdirectory absent from ldconfig.
    # Only an exact DT_NEEDED match enters the validated read-only mounts.
    pulse = cache.get("libpulse.so.0")
    if pulse:
        for helper in (pulse.parent / "pulseaudio").glob("libpulsecommon-*.so"):
            cache.setdefault(helper.name, helper)
    names = ["libSDL2-2.0.so.0", "libfreetype.so.6", "libGL.so.1", "libEGL.so.1"]
    if system_translator and "libvkd3d-shader.so.1" in cache:
        names.append("libvkd3d-shader.so.1")
    # SDL2-compat resolves SDL3 dynamically. A software EGL implementation
    # can be absent on headless/audio installations. Only a separately
    # authorized draw library can receive the chosen render node.
    if "libSDL3.so.0" in cache:
        names.append("libSDL3.so.0")
    args = []
    mesa = cache.get("libEGL_mesa.so.0")
    manifest = "/usr/share/glvnd/egl_vendor.d/50_mesa.json"
    if mesa and Path(manifest).is_file():
        names.append("libEGL_mesa.so.0")
        # ES providers link the GLVND ES dispatch library instead of libGL.
        # Keep software Mesa available even if a selected device fails.
        if "libGLESv2.so.2" in cache:
            names.append("libGLESv2.so.2")
        args += ["--ro-bind", manifest, manifest]
        # Some distributions split the loader shim from Mesa's Gallium DSO.
        drivers = [mesa.parent / "dri", Path("/usr/lib/dri"),
                   Path("/usr/lib64/dri"), Path("/usr/lib") / mesa.parent.name / "dri"]
        for folder in drivers:
            driver = folder / "swrast_dri.so"
            if driver.is_file():
                names.append(str(driver))
                args += ["--setenv", "LIBGL_DRIVERS_PATH", str(folder)]
                break
    if node is not None:
        try:
            gpu, drivers, _ = device_runtime(node, cache, draw=True)
            mounts = installed_libraries(names + drivers, cache)
        except (OSError, KeyError, ValueError, subprocess.SubprocessError):
            os.write(2, b"Selected draw GPU unavailable, using software rendering\n")
            mounts = installed_libraries(names, cache)
        else:
            args += gpu
    else:
        mounts = installed_libraries(names, cache)
    for path, source in mounts.items():
        args += ["--ro-bind", str(source), str(path)]
    args += ["--setenv", "LD_LIBRARY_PATH", ":".join(sorted({str(p.parent) for p in mounts}))]
    return args
