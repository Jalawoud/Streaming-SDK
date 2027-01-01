"""Run with dbus-run-session -- python3 desktop.py /path/to/host [name].
Requires a Linux desktop-shell build. No real tray, browser or system broker.
"""
from pathlib import Path
import os
import re
import signal
import socket
import subprocess
import sys
import tempfile
import time


def wait_for(predicate, seconds=15):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.05)
    raise AssertionError('desktop observation timed out')


def exercise(binary, name, root):
    env = dict(PATH=os.environ['PATH'], HOME=str(root), XDG_STATE_HOME=str(root),
               DBUS_SESSION_BUS_ADDRESS=os.environ['DBUS_SESSION_BUS_ADDRESS'],
               STREAMING_WEB_DIR=str(root))
    (root / 'index.html').write_text('fixture')
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    # A detached test runner can inherit SIG_IGN from nohup. Give the host
    # the normal interactive defaults required by ctrlc::try_set_handler.
    for sig in (signal.SIGINT, signal.SIGHUP, signal.SIGTERM):
        if signal.getsignal(sig) == signal.SIG_IGN:
            signal.signal(sig, signal.SIG_DFL)
    args = [binary, 'serve', '--portable', root / 'profile', '--init-port', str(port)]
    log = root / 'log'
    with log.open('wb') as output, subprocess.Popen(args, cwd=root, env=env, stderr=output) as child:
        def call(method, *args):
            return subprocess.run(['gdbus', 'call', '--session', '--dest',
                f'org.kde.StatusNotifierItem-{child.pid}-1', '--object-path', '/MenuBar',
                '--method', f'com.canonical.dbusmenu.{method}', *args],
                capture_output=True, timeout=3, text=True).stdout

        def layout():
            return call('GetLayout', '--', '0', '-1', '[]')

        def click(label):
            data = layout()
            item = re.search(r"\((\d+), \{[^}]*'label': <'" + re.escape(label) + "'>", data)
            assert item, data
            assert call('Event', item[1], 'clicked', '<0>', '0')

        try:
            wait_for(lambda: child.poll() is not None or 'Moonlight HTTP' in log.read_text())
            assert child.poll() is None, log.read_text()[-512:]
            wait_for(lambda: 'Open ' + name in layout())
            assert 'Ready' in layout() and 'Pair a client' in layout()
            click('Mute notifications')
            wait_for(lambda: 'Enable notifications' in layout())
            click('Restart host…')
            wait_for(lambda: 'Confirm restart' in layout())
            assert log.read_text().count('Moonlight HTTP') == 1
            click('Confirm restart and end streams')
            wait_for(lambda: log.read_text().count('Moonlight HTTP') == 2)
            wait_for(lambda: 'Mute notifications' in layout())
            click('Exit tray only')
            wait_for(lambda: not layout())
            assert child.poll() is None
            child.terminate()
            status = child.wait(timeout=10)
            assert status == 0, (status, log.read_text()[-1400:])
            print(f'{name}: tray menu, mute, restart, icon retirement and clean shutdown passed')
        finally:
            if child.poll() is None:
                child.kill()


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as temp:
        exercise(Path(sys.argv[1]).resolve(strict=True), sys.argv[2] if len(sys.argv) > 2 else 'Streaming Host', Path(temp))
