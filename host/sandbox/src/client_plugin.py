# Fixed client adapter runtime. Never consult a package for library names,
# filesystem paths, environment, permissions or arguments. The caller sends
# one snapshot per descriptor, in order, before any RPC descriptors.
def client_plugin(kind, args):
    import socket
    if kind not in ("timing", "media", "library"):
        raise ValueError("Unknown client adapter")
    channel = socket.socket(fileno=2)
    mounts = []

    def stage(tag, path):
        fd = descriptor(channel, tag)
        mounts.extend(["--perms", "0400", "--ro-bind-data", str(fd), path])

    stage(b"P", "/core-plugins/provider.so")
    if kind == "timing":
        stage(b"V", "/core-plugins/core.vrr.so")
    if kind == "media":
        stage(b"C", "/proc/self/cmdline")
    channel.detach()
    if kind == "media":
        mounts += client_runtime()
    at = args.index("--remount-ro")
    return args[:at] + mounts + args[at:]


def client_runtime():
    cache = library_cache()
    # SDL2 can link libpulse directly. Its versioned helper is installed
    # beside libpulse in a private subdirectory absent from ldconfig.
    # Only an exact DT_NEEDED match enters the validated read-only mounts.
    pulse = cache.get("libpulse.so.0")
    if pulse:
        for helper in (pulse.parent / "pulseaudio").glob("libpulsecommon-*.so"):
            cache.setdefault(helper.name, helper)
    names = ["libSDL2-2.0.so.0", "libfreetype.so.6", "libGL.so.1", "libEGL.so.1"]
    # SDL2-compat resolves SDL3 dynamically. A software EGL implementation
    # can be absent on headless/audio installations. Never mount a GPU node,
    # window server, audio socket, user home or input device for a provider.
    if "libSDL3.so.0" in cache:
        names.append("libSDL3.so.0")
    args = []
    mesa = cache.get("libEGL_mesa.so.0")
    manifest = "/usr/share/glvnd/egl_vendor.d/50_mesa.json"
    if mesa and Path(manifest).is_file():
        names.append("libEGL_mesa.so.0")
        # ES providers link the GLVND ES dispatch library instead of libGL.
        # The only EGL vendor remains the same private software Mesa.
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
    mounts = installed_libraries(names, cache)
    for path, source in mounts.items():
        args += ["--ro-bind", str(source), str(path)]
    args += ["--setenv", "LD_LIBRARY_PATH", ":".join(sorted({str(p.parent) for p in mounts}))]
    return args
