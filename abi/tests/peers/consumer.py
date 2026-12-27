import os
from pathlib import Path
import sys
from streaming_sdk import SDK


def record(method, data):
    sys.stdout.buffer.write(f"{method} {len(data)}\n".encode() + data)


def peer(method, data):
    record(method, data)
    reply = Path(f"reply{next(sequence)}").read_bytes()
    if method == "hooks.enter.wrap":
        record("hooks.next", sdk.service("hooks.next", data))
    return reply


sdk = SDK(os.environ["STREAMING_ABI_LIBRARY"])
sequence = iter(range(sys.maxsize))
with sdk.open(sys.argv[1], Path("config").read_bytes(), peer=peer) as endpoint:
    for i, method in enumerate(sys.argv[2:]):
        record(method, endpoint.call(method, Path(f"request{i}").read_bytes()))
