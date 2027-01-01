"""Evergreen per-user installer. Run this archive again to repair, upgrade or remove."""
import argparse
import ctypes
from contextlib import ExitStack
import fcntl
import hashlib
import json
import lzma
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile

import evergreen

RECEIPT = ".nonary-install.json"


def require(ok, message):
    if not ok:
        raise ValueError(message)


def xdg(key, default):
    path = Path(os.environ.get(key) or Path.home() / default)
    require(path.is_absolute(), f"{key} must be an absolute path")
    return path


def exchange(a, b, flag=2):
    # RENAME_EXCHANGE keeps the old installation available until integration succeeds.
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.renameat2(-100, os.fsencode(a), -100, os.fsencode(b), flag):
        code = ctypes.get_errno()
        raise OSError(code, os.strerror(code), b)


def write_file(path, data, mode):
    if data is None:
        path.unlink(missing_ok=True)
        return
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=path.parent) as tmp:
        file = Path(tmp) / "new"
        file.write_bytes(data)
        file.chmod(mode)
        file.replace(path)


def desktop_dir(runtime=None):
    try:
        command = ["xdg-user-dir"]
        if runtime:
            lib = runtime / "lib"
            command = [lib / "ld-linux-x86-64.so.2", "--library-path", lib, runtime / "bin/xdg-user-dir"]
        raw = subprocess.check_output([*command, "DESKTOP"], text=True, timeout=4).strip()
    except (OSError, subprocess.SubprocessError):
        return None
    folder = Path(raw)
    return folder if folder.is_absolute() and folder.is_dir() and not folder.samefile(Path.home()) else None


class Installer:
    def __init__(self, source):
        self.source = source
        with zipfile.ZipFile(source) as archive:
            self.info = json.loads(archive.read("setup.json"))
            self.icon = archive.read("app/icon.png")
        self.product = self.info["product"]
        require(re.fullmatch("[A-Za-z]+", self.product), "Invalid product")
        base = xdg("XDG_DATA_HOME", ".local/share")
        self.root = base / "nonary" / self.product
        self.menu = base / "applications" / f"io.github.Nonary.{self.product}.desktop"
        self.runtime = Path(sys.executable).parent.parent if self.info.get("portable") else None
        self.desktop = desktop_dir(self.runtime)
        if self.desktop:
            self.desktop /= self.product + ".desktop"
        self.channel = None
        self.size = sum(row[0] for row in self.info["files"].values())

    def current(self):
        require(not self.root.is_symlink(), f"Refusing linked destination {self.root}")
        if not self.root.exists():
            return None
        receipt = self.root / RECEIPT
        require(receipt.is_file() and not receipt.is_symlink(),
                f"{self.root} belongs to another installation. Move it first.")
        old = json.loads(receipt.read_bytes())
        require(old["product"] == self.product and old["format"] == 1, "Unknown installation")
        return old

    def action(self, old):
        if not old:
            return "Install"
        def version(v):
            return tuple(map(int, v.split(".")))
        if version(old["version"]) > version(self.info["version"]):
            return "Newer version installed"
        return "Repair" if old["version"] == self.info["version"] and not self.migrates(old) else "Upgrade"

    def migrates(self, old):
        # Permit only explicitly pinned preview transitions. Preserve the
        # same-version collision guard for every other pair of packages.
        previous = self.info.get("previous_preview")
        if not (previous and self.info.get("preview") and old.get("preview")):
            return False
        digest = hashlib.sha256(json.dumps(old["files"], sort_keys=True).encode()).hexdigest()
        return digest in previous if isinstance(previous, list) else digest == previous

    def shortcut(self):
        location = str(self.root)
        require(not any(ord(c) < 32 for c in location), "Invalid shortcut directory")
        quoted = re.sub(r'(["`$\\])', r'\\\1', location).replace("\\", "\\\\").replace("%", "%%")
        icon = location.replace("\\", "\\\\")
        return (f"[Desktop Entry]\nType=Application\nName={self.product}\n"
                f'Exec="{quoted}/launch"\nIcon={icon}/icon.png\n'
                "Terminal=false\nCategories=AudioVideo;\n").encode()

    def unpack(self, stage, progress):
        require(shutil.disk_usage(stage).free > self.size + 8*1024*1024, "Insufficient disk space")
        with zipfile.ZipFile(self.source) as archive, ExitStack() as stack:
            total = 0
            payload = None
            if self.runtime:
                wizard = {"runtime/" + line.split(" ", 2)[2]
                          for line in archive.read("runtime.lst").decode().splitlines()}
                raw = stack.enter_context(archive.open("payload.xz"))
                payload = stack.enter_context(lzma.open(raw))
            for name, (length, expected, executable) in self.info["files"].items():
                require(all(re.fullmatch(r"[a-zA-Z0-9_+@.-]+", s) and s not in (".", "..")
                            for s in name.split("/")), "Invalid package path")
                path = stage / name
                path.parent.mkdir(parents=True, exist_ok=True)
                digest = hashlib.sha256()
                with ExitStack() as item, path.open("xb") as out:
                    # Bootstrap files have already been decoded. Recheck the
                    # cached bytes before including them in the installation.
                    if not payload or name == "icon.png":
                        src = item.enter_context(archive.open("app/" + name))
                    elif name in wizard:
                        src = item.enter_context((self.runtime / name.removeprefix("runtime/")).open("rb"))
                    else:
                        src = payload
                    left = length
                    while left:
                        block = src.read(min(1024*1024, left))
                        require(block, f"Truncated file {name}")
                        digest.update(block)
                        out.write(block)
                        left -= len(block)
                        total += len(block)
                        progress(total / self.size * .8, "Verifying application files…")
                    require(src is payload or not src.read(1), f"Incorrect size for {name}")
                require(digest.hexdigest() == expected, f"Damaged file {name}. Download setup again.")
                path.chmod(0o755 if executable else 0o644)
            if payload:
                require(not payload.read(1), "Unexpected trailing application data")
        progress(.85, "Checking the application on this computer…")
        with tempfile.TemporaryDirectory() as home:
            env = dict(HOME=home, PATH="/usr/bin:/bin", LANG="C.UTF-8",
                       QT_QPA_PLATFORM="offscreen", QT_QUICK_BACKEND="software",
                       XDG_RUNTIME_DIR=home, XDG_CONFIG_HOME=home, XDG_DATA_HOME=home)
            program, *args = self.info["check"]
            require(program in self.info["files"], "Invalid application check")
            result = subprocess.run([stage / program, *args], env=env, cwd=stage, timeout=45,
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            output = result.stdout.decode(errors="replace")
            if "bwrap:" in output and result.returncode != 0 and self.runtime:
                raise ValueError("The private runtime could not start. Check whether this desktop permits "
                                 "unprivileged user namespaces and Bubblewrap.\n" + output[-420:])
            if "ModuleNotFoundError" in output or "Namespace Gtk not available" in output:
                raise ValueError("Install gtk3, python-gobject and python-cairo, then try again.")
            require(result.returncode == 0, "Application check failed.\n" + output[-650:])

    def run(self, mode, desktop=None, folder=None, progress=lambda *_: None):
        require(os.geteuid() != 0, "Run setup as your desktop user, without sudo.")
        require(platform.machine() == "x86_64", "This package requires x86-64 Linux.")
        if mode == "check":
            with tempfile.TemporaryDirectory(dir=self.runtime.parent if self.runtime else None) as tmp:
                self.unpack(Path(tmp), progress)
            return
        if mode == "extract":
            folder = folder.absolute()
            require(not folder.exists() and not folder.is_symlink(), "Choose a new folder")
            with tempfile.TemporaryDirectory(dir=folder.parent) as tmp:
                stage = Path(tmp) / "app"
                stage.mkdir()
                self.unpack(stage, progress)
                exchange(stage, folder, 1)  # RENAME_NOREPLACE
            return
        self.root.parent.mkdir(parents=True, exist_ok=True)
        lock = self.root.parent / ("." + self.product + ".lock")
        fd = os.open(lock, os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
        with os.fdopen(fd, "r+"):
            try:
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                raise ValueError(f"Close {self.product} and other setup windows first.") from None
            self.change(mode, desktop, progress)

    def change(self, mode, desktop, progress):
        old = self.current()
        removing = mode == "remove"
        if removing:
            require(old, "No managed installation was found.")
        else:
            require(self.action(old) != "Newer version installed", "Use a newer installer.")
            if old and old["version"] == self.info["version"]:
                require(old["files"] == self.info["files"] or self.migrates(old),
                        "This version has different files. Use a newer build or remove the old one first.")
        if old:
            allowed = set(old["files"]) | {RECEIPT}
            folders = {p.as_posix() for file in allowed for p in Path(file).parents}
            for path in self.root.rglob("*"):
                name = path.relative_to(self.root).as_posix()
                require(not path.is_symlink() and ((path.is_dir() and name in folders)
                        or (path.is_file() and name in allowed)),
                        f"Move unrecognized file out of the installation first\n{path}")
        want = not removing and (desktop if desktop is not None else bool(old and old["desktop"]))
        had = bool(old and old["desktop"])
        if had or want:
            require(self.desktop and (not had or str(self.desktop) == old["desktop"]),
                    "The desktop location has changed. Restore it before running setup.")
        entry = self.shortcut()
        changes = [(self.menu, None if removing else entry, 0o644)]
        if had or want:
            changes.append((self.desktop, entry if want else None, 0o755))
        backups = []
        for path, _, _ in changes:
            require(not path.is_symlink(), f"Refusing linked shortcut {path}")
            if path.exists():
                require(old and (path == self.menu or had) and path.is_file() and path.read_bytes() == entry,
                        f"Move the existing shortcut first\n{path}")
                backups.append((path, entry, path.stat().st_mode & 0o777))
            else:
                backups.append((path, None, 0))
        with tempfile.TemporaryDirectory(dir=self.root.parent) as tmp:
            stage = Path(tmp) / "app"
            if not removing:
                stage.mkdir()
                self.unpack(stage, progress)
                receipt = dict(self.info, format=1, desktop=str(self.desktop) if want else None)
                receipt["channel"] = self.channel or evergreen.initial(self.info, old)
                (stage / RECEIPT).write_text(json.dumps(receipt))
            progress(.96, "Updating shortcuts…")
            if removing:
                self.root.rename(stage)
            else:
                exchange(stage, self.root, 2 if old else 1)
            done = 0
            try:
                for change in changes:
                    write_file(*change)
                    done += 1
            except BaseException:
                if removing:
                    stage.rename(self.root)
                elif old:
                    exchange(stage, self.root)
                else:
                    self.root.rename(stage)
                for backup in reversed(backups[:done]):
                    write_file(*backup)
                raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_mutually_exclusive_group()
    for action in ("check", "install", "remove", "check-updates"):
        modes.add_argument("--" + action, dest="mode", action="store_const", const=action)
    modes.add_argument("--extract", type=Path, metavar="NEW_DIRECTORY")
    parser.add_argument("--desktop", action=argparse.BooleanOptionalAction, default=None)
    parser.add_argument("--channel", choices=evergreen.CHANNELS, help="release channel for setup")
    parser.add_argument("--bundled", action="store_true", help="use the included version offline")
    args = parser.parse_args()
    if args.bundled and args.mode == "check-updates":
        parser.error("--check-updates requires an online check")
    os.umask(0o077)
    setup = Installer(Path(sys.argv[0]).resolve())
    if setup.info.get("portable"):
        lib = setup.runtime / "lib"
        share = setup.runtime / "share"
        os.environ.update(GI_TYPELIB_PATH=str(lib / "girepository-1.0"),
                          GSETTINGS_SCHEMA_DIR=str(share / "glib-2.0/schemas"),
                          FONTCONFIG_FILE=str(share / "fonts.conf"),
                          GIO_MODULE_DIR=str(lib / "gio/modules"), GSETTINGS_BACKEND="memory")
        for key in ("GTK_PATH", "GTK_MODULES", "GDK_PIXBUF_MODULE_FILE"):
            os.environ.pop(key, None)
        if "SSL_CERT_FILE" not in os.environ:
            for path in ("/etc/ssl/certs/ca-certificates.crt", "/etc/pki/tls/certs/ca-bundle.crt",
                         "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
                         "/etc/ssl/ca-bundle.pem", "/etc/ssl/cert.pem", "/etc/ssl/certs/ca-bundle.crt",
                         str(share / "ca.pem")):
                if Path(path).is_file():
                    os.environ["SSL_CERT_FILE"] = path
                    break
    if not args.mode and not args.extract:
        try:
            import wizard
            import scene  # Load the product artwork dependencies before opening GTK.
        except (ImportError, ValueError) as exc:
            message = ("Graphical setup needs gtk3, python-gobject, python-cairo and librsvg. "
                       "On SteamOS, switch to Desktop Mode. For terminal options, run setup with --help.")
            if shutil.which("kdialog") and (os.getenv("DISPLAY") or os.getenv("WAYLAND_DISPLAY")):
                subprocess.run(["kdialog", "--error", message])
            raise RuntimeError(message) from exc
        return wizard.show(setup, args.channel, args.bundled, args.desktop)
    mode = "extract" if args.extract else args.mode
    if mode in ("install", "extract", "check-updates"):
        old = setup.current() if mode != "extract" else None
        setup.channel = args.channel or evergreen.initial(setup.info, old)
        if not args.bundled:
            try:
                discovery = evergreen.Discovery(setup, setup.channel)
                try:
                    offer = discovery.find()
                    if mode == "check-updates":
                        status = offer.version if offer else "no newer eligible Linux installer"
                        print(setup.product, setup.channel, status)
                        return
                    if offer:
                        print("Downloading", setup.product, offer.version, flush=True)
                        path = discovery.download(offer, lambda *_: None)
                        options = ["--extract", str(args.extract.absolute())] if args.extract else ["--install"]
                        if args.desktop is not None:
                            options.append("--desktop" if args.desktop else "--no-desktop")
                        child = discovery.launch(path, options)
                        return child.wait()
                finally:
                    discovery.close()
            except Exception as exc:
                raise RuntimeError(f"{exc} Retry or use --bundled for offline setup.") from exc
        evergreen.bundled(setup.info, setup.channel)
    setup.run(mode, args.desktop, args.extract)
    print(setup.product, setup.info["version"], mode, "OK")


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as exc:
        print(f"Setup failed — {exc}", file=sys.stderr)
        sys.exit(1)
