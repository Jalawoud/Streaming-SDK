"""Run a script with request dependencies or asynchronous callbacks.

The consumer emits @ready between calls and reads a one-byte index on stdin.
Only the harness computes inputs, decides when a pending request needs another
poll and compares the transcript. The same 30-second limit bounds the script.
"""
import io
from pathlib import Path
import subprocess
from threading import Timer
from time import sleep


READY = ("@ready", b"")


def read(stream):
    fields = stream.readline(1024).split()
    if len(fields) != 2:
        raise AssertionError(f"expected an event from the consumer, got {fields!r}")
    name, size = fields
    count = int(size)
    if not 0 <= count <= 16 * 1024 * 1024:
        raise AssertionError(f"invalid event length {count}")
    data = stream.read(count)
    if len(data) != count:
        raise AssertionError(f"truncated event {name!r}")
    return name.decode(), data


def run(script, command, env, stderr, pass_fds, encode, unordered):
    if len(script.calls) > 256:
        raise ValueError("too many steps")
    trace = io.BytesIO()
    replies = {}
    env["STREAMING_TEST_INTERACTIVE"] = "1"
    with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=stderr, env=env, pass_fds=pass_fds) as child:
        timer = Timer(30, child.kill)
        timer.start()
        try:
            if (first := read(child.stdout)) != READY:
                raise AssertionError(f"missing initial ready event, got {first!r}")
            seen = 0
            for event, index in script.call_events.items():
                name = script.calls[index]
                if index in script.inputs:
                    data = encode(script.inputs[index](replies))
                    Path(f"request{index}").write_bytes(data)
                while True:
                    child.stdin.write(bytes([index]))
                    child.stdin.flush()
                    records = []
                    while (item := read(child.stdout)) != READY:
                        records.append(item)
                    results = [v for key, v in records if key == name]
                    errors = [(k, v) for k, v in records if k == "!error"]
                    if len(results) != 1 or len(errors) > 1:
                        raise AssertionError(f"invalid replies for {name}: {[key for key, _ in records]}")
                    result = results[0]
                    status = int(errors[0][1]) if errors else 0
                    if script.retries.get(index) != (status, result):
                        break
                    # Only poll the exact documented pending state. In particular
                    # a BUSY response for another reason must fail immediately.
                    error = [("!error", str(status).encode())] if status else []
                    if records != [(name, result), *error]:
                        raise AssertionError(f"unexpected callbacks or status while polling {name}")
                    sleep(0.001)

                if bool(errors) != (index in script.failures):
                    raise AssertionError(f"{name} unexpected status {status} with {result[:120]!r}")
                if not errors:
                    replies[name] = result
                if unordered:
                    # A queued provider may call back before or after the
                    # operation returns. Wait for all of that call's callbacks
                    # before advancing, preserving their order and every byte.
                    callbacks = [(k, v) for k, v in records if k not in (name, "!error")]
                    while len(callbacks) < event - seen - 1:
                        callbacks.append(read(child.stdout))
                    records = callbacks + [(name, result), *errors]
                for key, data in records:
                    trace.write(f"{key} {len(data)}\n".encode() + data)
                seen += len(records)
            child.stdin.close()
            trace.write(child.stdout.read())  # retirement events
            return subprocess.CompletedProcess(command, child.wait(), trace.getvalue())
        finally:
            timer.cancel()
            if child.poll() is None:
                child.kill()
