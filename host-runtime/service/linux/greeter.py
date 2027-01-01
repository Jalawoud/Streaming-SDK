"""Opt-in Plasma Login and LightDM adapters and matching host-side session watcher.

The non-root greeter provides virtual output control or X11 frames, never X11
authority, an X socket, login fields or the display manager's control fds.
"""
import argparse
import contextlib
import json
import os
import re
import select
import signal
import socket
import stat
import struct
import subprocess
import sys
import time
import threading

WATCH = b"watch\n"
VIDEO = b"video\n"


def endpoint(uid):
    return "\0streaming.greeter.v1." + str(uid)


def peer(connection):
    return struct.unpack("3i", connection.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))[1]


def active():
    session = os.environ.get("XDG_SESSION_ID", "")
    if not session.isalnum() or not os.environ.get("DISPLAY"):
        return False
    result = subprocess.run(
        ["/usr/bin/loginctl", "show-session", session, "-p", "Class", "-p", "Type",
         "-p", "Seat", "-p", "Active", "-p", "User"], timeout=2, capture_output=True, text=True)
    return result.returncode == 0 and {
        "Class=greeter", "Type=x11", "Seat=seat0", "Active=yes", f"User={os.getuid()}"
    }.issubset(result.stdout.splitlines())


def video(connection):
    # Fixed output and format. The consumer cannot select a display or command.
    return subprocess.Popen([
        "/usr/bin/gst-launch-1.0", "-q", "ximagesrc", "use-damage=false",
        "!", "videoconvert", "!", "videoscale", "add-borders=false",
        "!", "video/x-raw,format=BGRx,width=1280,height=720,framerate=30/1",
        "!", "fdsink", "fd=1", "sync=false",
    ], stdin=subprocess.DEVNULL, stdout=connection, close_fds=True)


def retire(process):
    if process and process.stdin:
        with contextlib.suppress(BrokenPipeError):
            process.stdin.close()
    if process and process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=3)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


def offer(pidfd, owner):
    if not os.getuid() or not owner or owner == os.getuid():
        raise ValueError("distinct non-root greeter and host accounts required")
    with socket.socket(socket.AF_UNIX) as server, contextlib.ExitStack() as lifetime:
        server.bind(endpoint(os.getuid()))
        server.listen(4)
        watch = capture = None
        try:
            while not select.select([pidfd], [], [], 0)[0]:
                if not active():
                    if watch:
                        return
                    time.sleep(.25)
                    continue
                incoming = [pidfd, server] + ([watch] if watch else [])
                ready, _, _ = select.select(incoming, [], [], .25)
                if pidfd in ready:
                    return
                if watch in ready:
                    watch.close()
                    watch = None
                    retire(capture)
                if server not in ready:
                    continue
                connection, _ = server.accept()
                with connection:
                    if peer(connection) != owner:
                        continue
                    connection.settimeout(.5)
                    try:
                        request = connection.recv(6, socket.MSG_WAITALL)
                    except OSError:
                        continue
                    connection.setblocking(True)
                    if request == WATCH and not watch:
                        watch = lifetime.enter_context(connection.dup())
                        watch.sendall(WATCH)
                    elif request == VIDEO and watch and (not capture or capture.poll() is not None):
                        capture = video(connection)
        finally:
            retire(capture)


def wrap(owner, command):
    if not command:
        raise ValueError("missing display manager command")
    # The real greeter keeps its PID and inherited LightDM protocol descriptors.
    # Only a pidfd, standard diagnostics and the X11 environment reach the publisher.
    try:
        pidfd = os.pidfd_open(os.getpid())
        child = os.fork()
    except OSError as error:
        print("Greeter sharing unavailable:", error, file=sys.stderr)
    else:
        if child == 0:
            try:
                os.closerange(3, pidfd)
                os.closerange(pidfd + 1, os.sysconf("SC_OPEN_MAX"))
                offer(pidfd, owner)
            finally:
                os._exit(0)
        os.close(pidfd)
    os.execvp(command[0], command)



PLASMA = b"plasm\n"
KWIN_UNIT = "plasma-login-kwin_wayland.service"
LOGIN_UNIT = "plasma-login.service"


def output(*command):
    return subprocess.check_output(command, timeout=1, text=True, stderr=subprocess.DEVNULL).strip()


def plasma_session(uid):
    session = output("/usr/bin/loginctl", "show-seat", "seat0", "-p", "ActiveSession", "--value")
    if not re.fullmatch("[a-zA-Z0-9_.-]+", session):
        return None
    required = {"User": str(uid), "Name": "plasmalogin", "Class": "greeter",
                "Service": "plasmalogin-greeter", "Type": "wayland", "Remote": "no",
                "Active": "yes", "State": "active", "Seat": "seat0"}
    props = output("/usr/bin/loginctl", "show-session", session,
                   *(f"--property={key}" for key in required))
    if all(f"{key}={value}" in props.splitlines() for key, value in required.items()):
        return session
    return None


def plasma_display(kwin):
    # The user manager can precede KWin's choice of WAYLAND_DISPLAY.
    # Only use a socket served by the compositor pinned to this greeter.
    directory = os.environ["XDG_RUNTIME_DIR"]
    for name in os.listdir(directory):
        if not re.fullmatch("wayland-[0-9]+", name):
            continue
        with socket.socket(socket.AF_UNIX) as probe:
            try:
                probe.settimeout(.2)
                probe.connect(os.path.join(directory, name))
                pid, uid, _ = struct.unpack("3i", probe.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
                if pid == kwin and uid == os.getuid():
                    return name
            except OSError:
                continue
    raise RuntimeError("Plasma Login compositor unavailable")


def display_request(args):
    # The host can inspect the layout or enable and size ONE virtual output.
    # Never accept a physical output, arbitrary command, or disable operation.
    if args == ["--json"]:
        return True
    if not isinstance(args, list) or not 2 <= len(args) <= 10:
        return False
    target = None
    for arg in args:
        if not isinstance(arg, str):
            return False
        match = re.fullmatch(
            r"output\.(Virtual-[0-9]{1,10})\.(enable|mode\.[0-9]{1,10}|"
            r"position\.-?[0-9]{1,6},-?[0-9]{1,6}|priority\.[0-9]{1,3}|"
            r"scale\.[1-5](?:\.[0-9]{1,2})?|rotation\.none|mirror\.none|(?:hdr|wcg)\.disable)", arg)
        if not match or target and target != match[1]:
            return False
        target = match[1]
    return args[0].endswith(".enable") and ".mode." in args[1]


def kscreen(channel, display):
    channel.settimeout(.5)
    with channel.makefile("rb") as stream:
        line = stream.readline(2049)
    if not line.endswith(b"\n") or len(line) > 2048:
        return
    try:
        args = json.loads(line)
    except (ValueError, RecursionError):
        return
    if not display_request(args):
        return
    env = dict(os.environ, WAYLAND_DISPLAY=display, QT_QPA_PLATFORM="wayland",
               XDG_SESSION_TYPE="wayland")
    env.pop("WAYLAND_SOCKET", None)
    result = subprocess.run(["/usr/bin/kscreen-doctor", *args], env=env, timeout=1.5,
                            stdin=subprocess.DEVNULL, capture_output=True)
    if result.returncode == 0 and len(result.stdout) <= 1024 * 1024:
        channel.sendall(b"OK\n" + result.stdout)


def run_kscreen(channel, display):
    with channel, contextlib.suppress(OSError, subprocess.TimeoutExpired):
        kscreen(channel, display)


def plasma(owner):
    uid = os.getuid()
    if uid <= 0 or owner <= 0 or uid == owner:
        raise ValueError("distinct non-root greeter and host accounts required")
    with contextlib.ExitStack() as lifetime:
        def listen(address):
            server = lifetime.enter_context(socket.socket(socket.AF_UNIX))
            server.bind(address)
            server.listen(4)
            return server

        session = plasma_session(uid)
        if not session:
            raise RuntimeError("inactive Plasma Login session")
        pids = []
        for unit in (KWIN_UNIT, LOGIN_UNIT):
            pid = int(output("/usr/bin/systemctl", "--user", "show", unit, "-p", "MainPID", "--value"))
            fd = os.pidfd_open(pid)
            lifetime.callback(os.close, fd)
            pids.append(fd)
            if unit == KWIN_UNIT:
                display = plasma_display(pid)

        # Keep lifecycle checks independent of compositor command latency.
        # A new publisher cannot satisfy an old generation's requests.
        server = listen(endpoint(uid))
        generation = os.urandom(16).hex().encode()
        broker = listen(endpoint(uid) + "." + generation.decode())
        watch = worker = None
        while True:
            incoming = [*pids, server] if not watch else [*pids, watch]
            if watch and (not worker or not worker.is_alive()):
                incoming.append(broker)
            ready = select.select(incoming, [], [], .04 if worker else .2)[0]
            if worker and not worker.is_alive():
                worker = None
            if any(fd in ready for fd in pids) or plasma_session(uid) != session:
                return
            if watch in ready:
                return
            if server in ready:
                channel, _ = server.accept()
                with channel, contextlib.suppress(OSError):
                    channel.settimeout(.25)
                    if not watch and peer(channel) == owner and channel.recv(6, socket.MSG_WAITALL) == WATCH:
                        channel.sendall(PLASMA + generation)
                        watch = lifetime.enter_context(channel.dup())
            if broker in ready:
                channel, _ = broker.accept()
                if peer(channel) != owner:
                    channel.close()
                    continue
                worker = threading.Thread(target=run_kscreen, args=(channel, display), daemon=True)
                worker.start()


def connect(greeter):
    if not greeter or greeter == os.getuid():
        raise ValueError("unexpected greeter identity")
    connection = socket.socket(socket.AF_UNIX)
    try:
        connection.settimeout(1)
        connection.connect(endpoint(greeter))
        if peer(connection) != greeter:
            raise PermissionError("wrong greeter identity")
        connection.sendall(WATCH)
        with connection.makefile("rb") as replies:
            reply = replies.read(6)
            generation = replies.read(32) if reply == PLASMA else None
        if generation is not None:
            if not re.fullmatch(b"[0-9a-f]{32}", generation):
                raise ConnectionError("invalid display generation")
            return connection, generation.decode()
        if reply != WATCH:
            raise ConnectionError("greeter not active")
        return connection, None
    except OSError:
        connection.close()
        return None, None


def owner_session():
    """Identify only this host account's unlocked Plasma console."""
    session = output("/usr/bin/loginctl", "show-seat", "seat0", "-p", "ActiveSession", "--value")
    if not re.fullmatch("[a-zA-Z0-9_.-]+", session):
        return None
    required = {"User": str(os.getuid()), "Class": "user", "Type": "wayland",
                "Seat": "seat0", "Remote": "no", "Active": "yes", "State": "active",
                "LockedHint": "no"}
    props = output("/usr/bin/loginctl", "show-session", session, "-p", "Service",
                   *(f"--property={key}" for key in required)).splitlines()
    if not all(f"{key}={value}" in props for key, value in required.items()):
        return None
    if not {"Service=plasmalogin", "Service=plasmalogin-autologin"}.intersection(props):
        return None
    published = os.path.join(os.environ["XDG_RUNTIME_DIR"], "vibeshine2-display/current")
    try:
        name = os.readlink(published)
        if not re.fullmatch("[0-9a-f]{32}", name):
            return None
        info = os.stat(os.path.join(os.path.dirname(published), name), follow_symlinks=False)
        if info.st_uid == os.getuid() and stat.S_ISSOCK(info.st_mode):
            return session, name, info.st_ino
    except FileNotFoundError:
        pass
    return None


def transfer(host):
    """Hold only the existing PLAY. Idle listeners exit upon P."""
    deadline = time.monotonic() + 35
    approved = None
    try:
        host.stdin.write(b"P")
        host.stdin.flush()
        while host.poll() is None:
            try:
                current = owner_session()
            except (OSError, subprocess.SubprocessError):
                current = None
            if approved:
                if current != approved:
                    return
            elif time.monotonic() >= deadline:
                return
            elif current:
                host.stdin.write(b"D" + current[1].encode("ascii"))
                host.stdin.flush()
                approved = current
            time.sleep(.15)
    except BrokenPipeError:
        pass


def supervise(greeter, pin, command, handoff=False):
    """Serialize listener ownership across discovery, login and desktop."""
    if not re.fullmatch("paired|[0-9a-fA-F]{64}", pin) or not command:
        raise ValueError("expected paired or a certificate fingerprint and a host command")
    connection = None
    host = None
    role = None
    try:
        while True:
            if connection is None:
                connection, generation = connect(greeter)
            elif select.select([connection], [], [], 0)[0]:
                connection.close()
                connection = None
                if role == "plasma" and handoff:
                    transfer(host)
                    retire(host)
                    host = role = None
                    continue
            if connection:
                desired = "plasma" if generation else "greeter"
            elif os.path.exists(os.path.join(os.environ["XDG_RUNTIME_DIR"], "vibeshine2-display/current")):
                desired = "desktop"
            else:
                desired = "discovery"
            if role != desired:
                retire(host)
                options = ["--supervised"]
                env = os.environ.copy()
                env.pop("STREAMING_PLASMA_LOGIN", None)
                if desired == "plasma":
                    env["STREAMING_PLASMA_LOGIN"] = f"{greeter}.{generation}"
                    options.extend(["--greeter-client", pin])
                    if handoff:
                        options.append("--console-handoff")
                elif desired == "greeter":
                    options.extend(["--greeter-client", pin, "--desktop-source", f"greeter:{greeter}"])
                elif desired == "discovery":
                    options = ["--discovery-only"]
                host = subprocess.Popen([*command, *options, "--init-port", "48989", "--lan"],
                                        stdin=subprocess.PIPE, env=env)
                role = desired
            if host.poll() is not None:
                return host.returncode or 1
            if connection and role == "plasma" and handoff:
                # Retire input as soon as the publisher closes its watch.
                select.select([connection], [], [], .2)
            else:
                time.sleep(.2)
    finally:
        retire(host)
        if connection:
            connection.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("role", choices=("wrap", "watch", "watch-console", "plasma"))
    parser.add_argument("uid", type=int)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    if args.role == "plasma":
        return plasma(args.uid)
    if args.role == "wrap":
        wrap(args.uid, args.command)
    else:
        signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
        return supervise(args.uid, args.command[0], args.command[1:], args.role == "watch-console")


if __name__ == "__main__":
    sys.exit(main())
