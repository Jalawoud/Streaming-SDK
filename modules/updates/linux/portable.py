"""Collect a private x86-64 runtime from a clean, versioned Arch /usr tree."""
from functools import cache
from pathlib import Path
import os
import re
import subprocess

HERE = Path(__file__).resolve().parent


@cache
def needed(path):
    with path.open("rb") as f:
        if f.read(4) != b"\x7fELF":
            return ()
    dynamic = subprocess.check_output(["readelf", "-dW", path], text=True)
    return re.findall(r"\(NEEDED\).*?\[(.*?)\]", dynamic)


def runtime(usr, product, files, executables, scratch, compact_libs=None, private_libraries=None):
    usr = usr.resolve(strict=True)
    lib = usr / "lib"
    # Only substitute the two ABI-matched libraries from the product build.
    overrides = {}
    if compact_libs:
        for soname in ("libavcodec.so.63", "libxml2.so.16"):
            source = (compact_libs / product / soname).resolve(strict=True)
            if not source.is_relative_to(compact_libs.resolve()):
                raise ValueError(f"Unexpected library source {source}")
            dynamic = subprocess.check_output(["readelf", "-dW", source], text=True, env=dict(os.environ, LC_ALL="C"))
            if f"Library soname: [{soname}]" not in dynamic:
                raise ValueError(f"Wrong runtime ABI for {soname}")
            overrides["lib/" + soname] = source
    # A verified module group resolves its own libraries in a private
    # directory at runtime. Only its members can use those providers.
    private_libraries = private_libraries or {}
    if not private_libraries.keys() <= set(files.values()):
        raise ValueError("Private libraries must be bundled with the application")
    provided = set(private_libraries.values())
    paths = {}
    pending = []

    def add(name, source=None):
        if name in paths:
            return
        source = (source or overrides.get(name) or usr / name).resolve(strict=True)
        if not source.is_file() or not (source.is_relative_to(usr) or source.is_relative_to(scratch)
                                        or source == overrides.get(name)):
            raise ValueError(f"Invalid runtime input {source}")
        paths[name] = source
        pending.append(source)

    def include(pattern):
        for path in sorted(usr.glob(pattern)):
            if path.is_file() and not path.is_symlink():
                add(path.relative_to(usr).as_posix())

    def closure():
        while pending:
            source = pending.pop()
            for name in needed(source):
                if source in private_libraries and name in provided:
                    continue
                if (lib / "pulseaudio" / name).is_file():
                    add("lib/" + name, lib / "pulseaudio" / name)
                elif (lib / "libproxy" / name).is_file():
                    add("lib/libproxy/" + name)
                else:
                    add("lib/" + name)

    add("bin/python3")
    for path in (lib / "python3.14").rglob("*"):
        parts = path.relative_to(lib / "python3.14").parts
        if parts[0] == "site-packages" and (len(parts) < 2 or parts[1] not in ("gi", "cairo")):
            continue
        if (parts[0] in ("test", "tkinter", "idlelib", "ensurepip", "turtledemo", "venv")
                or parts[0] in ("pydoc_data", "unittest", "turtle.py", "antigravity.py", "this.py")
                or "tests" in parts or path.name.startswith(("_tkinter", "_test", "_ctypes_test"))):
            continue
        if path.suffix in (".py", ".so") and path.is_file():
            add(path.relative_to(usr).as_posix())
    for name in ("ld-linux-x86-64.so.2", "libgtk-3.so.0", "libgirepository-2.0.so.0",
                 "libgirepository-1.0.so.1", "libcrypto.so.3", "libnss_dns.so.2", "libnss_files.so.2"):
        add("lib/" + name)
    if product == "Tsuki":
        add("lib/librsvg-2.so.2")
    # Only the GTK desktop and portal code use Python introspection.
    # Media tools use their native plugins directly.
    for path in sorted((lib / "girepository-1.0").glob("*.typelib")):
        if not path.name.startswith(("Gst", "Wp-", "Vulkan-", "Avahi", "Colord-", "CloudProviders-")):
            add(path.relative_to(usr).as_posix())
    include("lib/locale/C.utf8/**/*")
    add("bin/xdg-user-dir")
    # Export only the clean sysroot's Mozilla server roots. Never capture
    # locally added trust from the build machine.
    subprocess.run(["bwrap", "--ro-bind", usr, "/usr", "--symlink", "usr/lib", "/lib64",
                    "--symlink", "usr/lib", "/lib", "--dev", "/dev", "--proc", "/proc",
                    "--dir", "/etc", "--tmpfs", "/tmp", "--clearenv", "--setenv", "HOME", "/tmp",
                    "--bind", scratch, "/out", "/usr/bin/trust", "extract", "--filter=ca-anchors",
                    "--format=pem-bundle", "--purpose=server-auth", "/out/ca.pem"], check=True)
    add("share/ca.pem", scratch / "ca.pem")
    for name in ("DejaVuSans", "DejaVuSans-Bold", "DejaVuSerif"):
        add(f"share/fonts/TTF/{name}.ttf")
    font = scratch / "fonts.conf"
    font.write_text("""<?xml version="1.0"?>
<!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">
<fontconfig><dir prefix="relative">fonts</dir><dir>/usr/share/fonts</dir>
<dir>/host-usr/share/fonts</dir><dir prefix="xdg">fonts</dir>
<alias><family>serif</family><prefer><family>DejaVu Serif</family></prefer></alias>
<alias><family>sans-serif</family><prefer><family>DejaVu Sans</family></prefer></alias>
<cachedir prefix="xdg">fontconfig</cachedir></fontconfig>""")
    add("share/fonts.conf", font)
    marker = scratch / "mount"
    marker.touch()
    for name in ("glvnd", "egl", "vulkan", "libdrm", "drirc.d"):
        add(f"share/{name}/.mount", marker)
    subprocess.run(["glib-compile-schemas", "--targetdir", scratch, usr / "share/glib-2.0/schemas"], check=True)
    add("share/glib-2.0/schemas/gschemas.compiled", scratch / "gschemas.compiled")
    closure()
    wizard = sorted(paths)
    # Keep the desktop SDK and the host's media tools in the same private /usr.
    for name in ("bin/bwrap", "bin/sh", "bin/ldconfig", "bin/gio", "lib/libseccomp.so.2",
                 "lib/libdbus-1.so.3", "lib/libudev.so.1", "lib/libpipewire-0.3.so.0"):
        add(name)
    # Both products are PipeWire clients. Include the modules named by
    # client.conf and preserve the separately dlopen'd Opus audio backend.
    add("lib/libopus.so.0")
    config = (usr / "share/pipewire/client.conf").read_text()
    for module in sorted(set(re.findall(r"libpipewire-module-[a-z0-9-]+", config))):
        add(f"lib/pipewire-0.3/{module}.so")
    for pattern in ("lib/spa-0.2/support/*.so",
                    "lib/spa-0.2/audioconvert/*.so", "lib/spa-0.2/videoconvert/*.so",
                    "share/pipewire/client.conf"):
        include(pattern)
    if product == "Tsuki":
        add("bin/readelf")
        add("bin/dirname")
        add("bin/flock")
        for name in ("libSDL3.so.0", "libSDL2-2.0.so.0", "libpulse.so.0", "libvulkan.so.1",
                     "libva.so.2", "libva-drm.so.2", "libva-x11.so.2", "libEGL.so.1"):
            add("lib/" + name)
        for plugin in ("platforms", "imageformats", "tls", "xcbglintegrations",
                       "wayland-graphics-integration-client", "wayland-decoration-client",
                       "wayland-shell-integration", "iconengines"):
            include("lib/qt6/plugins/" + plugin + "/*.so")
        for module in ("QML", "QtQml", "QtQuick", "QtCore"):
            for p in (lib / "qt6/qml" / module).rglob("*"):
                # runtime.py explicitly selects Basic. These are optional
                # alternate styles in QtQuick.Controls/qmldir.
                parts = p.relative_to(lib / "qt6/qml").parts
                if (parts[:2] == ("QtQuick", "Controls") and len(parts) > 2
                        and parts[2] in ("FluentWinUI3", "Fusion", "Imagine", "Material", "Universal")):
                    continue
                if p.is_file() and p.suffix not in (".qmltypes", ".metainfo") and "designer" not in p.parts:
                    add(p.relative_to(usr).as_posix())
        include("share/xkeyboard-config-2/**/*")
        include("share/alsa/*.conf")
        include("share/alsa/pcm/*.conf")
    else:
        for name in ("gst-launch-1.0", "gst-inspect-1.0", "pw-dump"):
            add("bin/" + name)
        add("lib/gstreamer-1.0/gst-plugin-scanner")
        for plugin in ("coreelements", "pipewire", "videoconvertscale", "videorate", "ximagesrc",
                       "rawparse", "videotestsrc"):
            add("lib/gstreamer-1.0/libgst" + plugin + ".so")
    pending.extend(files.values())
    closure()
    # The isolated Qt launcher enumerates trusted libraries through ldconfig -p.
    # Generate its cache from the packaged SONAME set, never the builder's cache.
    listing = scratch / "cache-root"
    (listing / "usr/lib").mkdir(parents=True)
    (listing / "etc").mkdir()
    for name, path in paths.items():
        if name.startswith("lib/") and name.count("/") == 1:
            (listing / "usr" / name).symlink_to(path)
    subprocess.run(["bwrap", "--ro-bind", "/", "/", "--bind", listing / "etc", "/etc",
                    "--ro-bind", listing / "usr/lib", "/usr/lib", "--", usr / "bin/ldconfig",
                    "-X", "-i"], check=True)
    add("ld.so.cache", listing / "etc/ld.so.cache")
    # Keep license names separate from the strict installed path alphabet.
    for i, path in enumerate(sorted((usr / "share/licenses").rglob("*"))):
        if path.is_file() and not path.is_symlink():
            name = re.sub("[^A-Za-z0-9_.+-]", "_", str(path.relative_to(usr / "share/licenses")))
            add(f"licenses/{i}-{name[:140]}", path)
    for name, src in paths.items():
        key = "runtime/" + name
        files[key] = src
        if name.startswith("bin/") or name.endswith(("/ld-linux-x86-64.so.2", "/gst-plugin-scanner")):
            executables.add(key)
    files["desktop"] = files["launch"]
    files["launch"] = HERE / "launch"
    files["runtime.py"] = HERE / "runtime.py"
    executables.add("desktop")
    return wizard


def bootstrap(dest, target):
    triple = "x86_64-unknown-linux-gnu"
    subprocess.run(["cargo", "build", "--locked", "--release", "--target", triple,
                    "--manifest-path", HERE / "portable/Cargo.toml", "--target-dir", target],
                   env=dict(os.environ, RUSTFLAGS="-C target-feature=+crt-static -C target-cpu=x86-64"),
                   check=True)
    dest.write_bytes((target / triple / "release/nonary-setup").read_bytes())
