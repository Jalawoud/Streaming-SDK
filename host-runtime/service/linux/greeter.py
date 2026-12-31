"""Opt-in X11 display-manager wrapper and matching host-side session watcher.

One non-root greeter offers only rendered frames. It never exports X11
authority, an X socket, login fields or the display manager's control fds.
"""
import argparse
import contextlib
import os
import re
import select
import signal
import socket
import struct
import subprocess
import sys
import time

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
        if connection.recv(6, socket.MSG_WAITALL) != WATCH:
            raise ConnectionError("greeter not active")
        return connection
    except OSError:
        connection.close()
        return None


def supervise(greeter, pin, command):
    """Serialize host ownership. No greeter stream can survive its publisher."""
    if not re.fullmatch("[0-9a-fA-F]{64}", pin) or not command:
        raise ValueError("expected a paired certificate fingerprint and a host command")
    connection = None
    host = None
    role = None
    try:
        while True:
            if connection is None:
                connection = connect(greeter)
            elif select.select([connection], [], [], 0)[0]:
                connection.close()
                connection = None
            if connection:
                desired = "greeter"
            elif os.path.exists(os.path.join(os.environ["XDG_RUNTIME_DIR"], "vibeshine2-display/current")):
                desired = "desktop"
            else:
                desired = "discovery"
            if role != desired:
                retire(host)
                options = ["--supervised"]
                if desired == "greeter":
                    options.extend(["--greeter-client", pin, "--desktop-source", f"greeter:{greeter}"])
                elif desired == "discovery":
                    options = ["--discovery-only"]
                host = subprocess.Popen([*command, *options, "--init-port", "48989", "--lan"],
                                        stdin=subprocess.PIPE)
                role = desired
            if host.poll() is not None:
                return host.returncode or 1
            time.sleep(.2)
    finally:
        retire(host)
        if connection:
            connection.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("role", choices=("wrap", "watch"))
    parser.add_argument("uid", type=int)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    if args.role == "wrap":
        wrap(args.uid, args.command)
    else:
        signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
        return supervise(args.uid, args.command[0], args.command[1:])


if __name__ == "__main__":
    sys.exit(main())
