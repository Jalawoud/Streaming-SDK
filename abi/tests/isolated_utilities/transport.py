"""Bounded pipes for the fixed fixtures. The owner always creates and retires workers."""
from contextlib import contextmanager
import json
import os
import queue
import subprocess
import threading
import time

from streaming_sdk import SDKError

LIMIT = 60 * 1024
TIMEOUT = 12


def encode(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode()


def check(endpoint, method, payload=b""):
    return json.loads(endpoint.call(method, payload))


def denied(endpoint, method, value, expected):
    try:
        endpoint.call_json(method, value)
    except SDKError as error:
        assert str(error) == expected, error
    else:
        raise AssertionError(f"{method} should have failed")


class Pipe:
    def __init__(self, write, chunk):
        self.write = write
        self.chunk = chunk
        self.buffer = bytearray()

    def read(self, count):
        assert 0 < count <= LIMIT
        deadline = time.monotonic() + TIMEOUT
        while len(self.buffer) < count:
            if time.monotonic() >= deadline:
                raise TimeoutError("no worker reply")
            block = self.chunk()
            if block:
                self.buffer.extend(block)
            else:
                time.sleep(.002)
        output = bytes(self.buffer[:count])
        del self.buffer[:count]
        return output

    def frame(self):
        size = int.from_bytes(self.read(4), "big")
        return json.loads(self.read(size))

    def send(self, value):
        data = encode(value)
        assert 0 < len(data) <= LIMIT
        self.write(len(data).to_bytes(4, "big") + data)

    def start(self, role):
        self.write(role.encode())
        assert self.frame() == dict(role=ord(role), abi=1)


@contextmanager
def direct(image, role, *, launcher=()):
    # Use identical bytes for the control. Do not inherit SDK service channels.
    # A synthetic loopback test can give the control a private network too.
    env = {k: os.environ[k] for k in ("PATH", "SYSTEMROOT") if k in os.environ}
    with subprocess.Popen([*launcher, str(image)], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          env=env, bufsize=0) as child:
        output = queue.Queue(maxsize=8)

        def collect():
            while block := child.stdout.read(16384):
                output.put(block, timeout=TIMEOUT)
            output.put(None, timeout=TIMEOUT)

        reader = threading.Thread(target=collect, daemon=True)
        reader.start()

        def chunk():
            block = output.get(timeout=TIMEOUT)
            if block is None:
                raise EOFError("worker exited early")
            return block

        def write(data):
            while data:
                count = child.stdin.write(data)
                assert count
                data = data[count:]

        try:
            pipe = Pipe(write, chunk)
            pipe.start(role)
            yield pipe
            child.stdin.close()
            assert child.wait(timeout=TIMEOUT) == 0
            reader.join(timeout=TIMEOUT)
            assert not pipe.buffer and output.get(timeout=TIMEOUT) is None
        finally:
            if child.poll() is None:
                child.kill()
                child.wait(timeout=TIMEOUT)


@contextmanager
def approved(sdk, image, config, grants, scope):
    identity = dict(owner="example.utility", scope=scope, revision=1)
    status = dict(identity, active=True, confirmed=False, level="user",
                  snapshot=dict(level="user", revision=1, operations=grants))
    started = []

    def load(operation, payload):
        assert operation == "sandbox.image" and not started
        assert json.loads(payload) == status
        started.append(True)
        return image.read_bytes()

    with sdk.open("sandbox", config, load) as sandbox:
        request = dict(identity, request=dict(required=grants), approved=grants)
        assert sandbox.call_json("activate", request) is True
        assert check(sandbox, "spawn") is True and started
        assert check(sandbox, "active") is True
        yield sandbox, status
        assert check(sandbox, "status") == dict(status, active=False, confirmed=True)


@contextmanager
def isolated(sdk, image, role, *, grants=(), resources=None):
    rules = [dict(operation=operation, access="ordinary") for operation in grants]
    config = dict(policy=dict(rules=rules)) if rules else {}
    scope = "utility"
    if resources:
        config["resources"] = resources
        with sdk.open("sandbox", config) as review:
            inspected = check(review, "resources")
            assert inspected["operations"] == list(grants) and inspected["paths"] is None
            scope = inspected["scope"]
            selected = json.loads(scope)["sandbox"]
            assert selected["native"] is False
            assert all(selected["resources"][key] == value for key, value in resources.items())
    with approved(sdk, image, config, list(grants), scope) as (sandbox, status):
        assert check(sandbox, "activation") == status

        def write(data):
            assert check(sandbox, "write", data) is True

        pipe = Pipe(write, lambda: sandbox.call("read"))
        try:
            pipe.start(role)
            assert check(sandbox, "confirm") is True
            assert check(sandbox, "activation") == dict(status, confirmed=True)
            yield pipe
            assert not pipe.buffer
        except Exception as exc:
            # Keep the original failure. Report only owner-observed exit
            # status, never the worker's buffers or diagnostic stream.
            try:
                reply = sandbox.call_json("retire", dict(report_exit=True, timeout_ms=3000))
                code = reply and reply.get("code")
                status_code = f"{code} (0x{code & 0xffffffff:08x})" if code is not None else "unknown"
            except SDKError:
                status_code = "unavailable"
            exc.add_note(f"isolated fixture {role} exit code {status_code}")
            raise
        # Retirement drops the input sender before collecting the child.
        # A separate close could let the supervisor reap the process first.
        reply = sandbox.call_json("retire", dict(report_exit=True, timeout_ms=TIMEOUT * 1000))
        assert reply == dict(success=True, code=0), reply


@contextmanager
def connected(sdk, pipe, descriptor, caller, *, raw=False, forward=None):
    interface = dict(id=descriptor["id"], major=descriptor["major"], min_minor=0)
    config = dict(transport=dict(interface=interface, layer=forward is not None, scoped=False))
    allowed = {"caller": caller}

    def transport(method, data):
        if method == "worker.read":
            return pipe.read(int(data))
        if method == "worker.write":
            pipe.write(data)
            return b""
        if method == "worker.flush":
            return b""
        if method == "worker.forward" and forward is not None:
            return encode(forward(json.loads(data)))
        assert method == "worker.authorize"
        request = json.loads(data)
        assert request["descriptor"] == descriptor
        assert request["operation"] in descriptor["operations"]
        if raw:
            assert request.pop("raw") is True
        assert set(request) == {"operation", "input", "descriptor"}
        return encode(allowed or None)

    with sdk.open("interfaces", config, transport) as channel:
        actual = check(channel, "worker.descriptor")
        assert actual == descriptor, actual
        yield channel, allowed


@contextmanager
def mailbox(worker):
    # Host hook callbacks may arrive on different threads. Each SDK endpoint
    # must be opened, invoked and retired on the same owner thread.
    inbox = queue.Queue(maxsize=1)
    outbox = queue.Queue(maxsize=1)
    lock = threading.Lock()

    def serve():
        try:
            with worker() as handler:
                outbox.put(None)
                while (item := inbox.get()) is not None:
                    try:
                        answer = handler(*item)
                    except Exception as error:
                        answer = error
                    outbox.put(answer)
            outbox.put(None)
        except Exception as error:
            outbox.put(error)

    def receive():
        answer = outbox.get(timeout=TIMEOUT)
        if isinstance(answer, Exception):
            raise answer
        return answer

    def request(*args):
        with lock:
            inbox.put(args, timeout=TIMEOUT)
            return receive()

    thread = threading.Thread(target=serve, daemon=True)
    thread.start()
    receive()
    try:
        yield request
    finally:
        with lock:
            inbox.put(None, timeout=TIMEOUT)
            receive()
        thread.join(timeout=TIMEOUT)
        assert not thread.is_alive()
