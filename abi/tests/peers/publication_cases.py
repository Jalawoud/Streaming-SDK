"""Run the binding on both ends of the private Linux encoder protocol."""
import os
import socket
import sys
from struct import pack
from unittest.mock import patch

from encoder_cases import (CATALOG, CODED, COMPLETE, FRAME, OK, OUTPUT, PIXELS, ROUTE,
                           completion, packet)
from isolated_media_cases import DESCRIPTOR, HINTED, REGION
from worker_stdio_cases import _exchange, _frame, _text


def _media(header, body=b""):
    encoded = _text(header).encode()
    return b"M" + pack(">II", len(encoded), len(body)) + encoded + body


def run(Scenario):
    if os.environ.get("STREAMING_WORKER_SCENARIO") != "1":
        return
    s = Scenario("encoder", dict(provider="callback"))
    incoming = []
    outgoing = [dict(protocol="streaming.interfaces.v3", descriptor=DESCRIPTOR)]

    def invoke(op, payload=None, answer=OK):
        incoming.append(dict(caller="vibeshine-core", operation=op, payload=_text(payload)))
        outgoing.append(completion(_text(answer)))

    s.peer("encoder.enumerate", None, CATALOG)
    invoke("enumerate", answer=CATALOG)
    s.peer("encoder.probe", ROUTE, OK)
    s.peer("encoder.cleanup", None, OK)
    invoke("probe", ROUTE)
    invoke("handoff")
    s.peer("encoder.open", ROUTE, OK)
    invoke("open", ROUTE)
    s.peer("encoder.control", "RequestKeyframe", completion("Applied"))
    invoke("control", {"control": "RequestKeyframe"}, {"Ok": "Applied"})
    s.peer("encoder.submit", (FRAME, PIXELS), completion(True))
    invoke("submit", answer={"Ok": True})
    s.peer("encoder.poll", None, packet(OUTPUT, CODED))
    invoke("poll", {"output_due": True}, {"Ok": False})
    s.peer("encoder.drain", None, COMPLETE)
    invoke("drain")
    s.peer("encoder.cleanup", None, OK)
    s.call("worker_publish", result=None)

    # The SDK receives exactly one private media socket over stderr. Both
    # directions fit in the socket buffers, so the fixture needs no I/O thread.
    grant, child = socket.socketpair()
    media, remote = socket.socketpair()
    with grant, child, media, remote:
        socket.send_fds(grant, [b"E"], [remote.fileno()])
        remote.close()
        media.settimeout(2)
        media.sendall(_media(FRAME, PIXELS))
        with patch.dict(os.environ, STREAMING_ENCODER_CHANNEL="1", STREAMING_SCOPED_CALLS="0"):
            try:
                _exchange(s, incoming, outgoing, stderr=child)
            finally:
                child.close()
                grant.settimeout(2)
                if diagnostics := grant.recv(65536):
                    sys.stderr.buffer.write(diagnostics)
        expected = _media(OUTPUT, CODED) + _media("Complete")
        with media.makefile("rb") as output:
            assert output.read(len(expected) + 1) == expected

    # Reverse the exchange. Give the binding exactly the two host channel
    # descriptors and verify the control requests and pixels it sends.
    for minor in (5, 6):
        reverse(Scenario, minor, incoming, outgoing, expected)


def reverse(Scenario, minor, incoming, outgoing, expected):
    # Both workers negotiate handoff. Only v1.6 may receive a region payload.
    # Verify the exact control bytes alongside the unmodified picture.
    descriptor = dict(DESCRIPTOR, minor=minor)
    outgoing = [dict(outgoing[0], descriptor=descriptor), *outgoing[1:]]
    if minor == 6:
        hints = dict(sequence=FRAME["Cpu"]["sequence"], regions=[REGION])
        incoming = [dict(msg, payload=_text(hints)) if msg["operation"] == "submit" else msg
                    for msg in incoming]
    control, provider = socket.socketpair()
    media, remote = socket.socketpair()
    with control, provider, media, remote:
        provider.settimeout(2)
        remote.settimeout(2)
        provider.sendall(b"".join(map(_frame, outgoing)))
        remote.sendall(expected)
        channels = dict(control_fd=control.fileno(), media_fd=media.fileno(), timeout_ms=5000)
        s = Scenario("encoder", dict(provider="worker", channels=channels), peer=False)
        s.call("descriptor", result=descriptor)
        s.call("enumerate", result=CATALOG)
        s.call("probe", ROUTE, OK)
        s.call("handoff", result=OK)
        s.call("open", ROUTE, OK)
        s.call("control", "RequestKeyframe", completion("Applied"))
        s.call("submit", HINTED, completion(True))
        s.call("poll", result=(OUTPUT, CODED))
        s.call("output_due", result={"Ok": False})
        s.call("drain", result=COMPLETE)
        s.call("shutdown", result=None)
        s.error("poll", diagnostic=b"Worker connection retired")
        s.run(subset=True, pass_fds=(control.fileno(), media.fileno()))
        requests = b"".join(map(_frame, incoming))
        with provider.makefile("rb") as wire:
            assert wire.read(len(requests) + 1) == requests
        keys = "width height format color sequence timestamp_ns planes".split()
        frame = _media({"Cpu": {k: FRAME["Cpu"][k] for k in keys}}, PIXELS)
        with remote.makefile("rb") as wire:
            assert wire.read(len(frame) + 1) == frame
