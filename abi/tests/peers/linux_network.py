"""Linux loopback and private worker channels. No external peers."""
from contextlib import contextmanager
import json
import os
import socket
from struct import pack
from unittest.mock import patch

from admission_cases import wire
from worker_stdio_cases import _frame


HOST = "127.0.0.1"
PLUGIN = "fixture.loopback"


@contextmanager
def reserved_address():
    # Grants and requests must agree on the address before the consumer starts.
    # Retain a non-listening reservation throughout. On Linux SO_REUSEADDR lets
    # the SDK's TcpListener bind it without a close-and-rebind race.
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as guard:
        guard.bind((HOST, 0))
        guard.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        yield f"{HOST}:{guard.getsockname()[1]}"


def handle(number, *, local=None, peer=None):
    return dict(status="ok", id=number, local=local, peer=peer)


def accepted(number):
    def check(raw):
        value = json.loads(raw)
        host, _, port = value["peer"].rpartition(":")
        return (host == HOST and 0 < int(port) <= 65535
                and value == handle(number, peer=f"{HOST}:{int(port)}"))
    return check


def run(Scenario):
    worker_receive(Scenario)
    governed_exchange(Scenario)
    with reserved_address() as restricted, reserved_address() as tcp, reserved_address() as rtsp:
        s = Scenario("network")
        s.peer("network.grants", {}, dict(
            plugin=PLUGIN, tcp=[restricted, tcp, rtsp],
            listeners=[dict(bind=restricted, peers=[]), dict(bind=tcp, peers=[HOST])],
            rtsp=[dict(bind=rtsp, peers=[HOST])]))

        # Granting outbound TCP and a bind does not authorize an incoming peer.
        s.call("listen_persistent_tcp", dict(address=restricted, purpose="Control"), handle(1, local=restricted))
        s.call("connect_tcp", dict(address=restricted, purpose="Client"), handle(2, peer=restricted))
        s.call("accept.1", result=dict(status="denied", reason="AUTHORIZATION_DENIED", audit_id=3))
        s.call("audit", result=[
            dict(plugin=PLUGIN, audit_id=1, purpose="Control", reason="PLUGIN_NETWORK_AUTHORIZED"),
            dict(plugin=PLUGIN, audit_id=2, purpose="Client", reason="PLUGIN_NETWORK_AUTHORIZED"),
            dict(plugin=PLUGIN, audit_id=3, purpose="Control", reason="AUTHORIZATION_DENIED")])
        s.call("recv.2", 1, b"")
        s.call("close.2", result=None)
        s.call("close.1", result=None)

        request = dict(address=tcp, purpose="Preview")
        s.call("listen_tcp", request, handle(3, local=tcp))
        s.call("connect_tcp", request, handle(4, peer=tcp))
        s.call("accept.3", result=accepted(5))
        s.call("send.4", b"\x00\xff", 2)
        s.call("recv.5", 2, b"\x00\xff")
        s.peer("network.authorize_upgrade", 5, True)
        s.call("upgrade_tcp.5", result=None)
        s.peer("network.authorize_upgrade", 5, True)
        s.error("upgrade_tcp.5", code=2, diagnostic=lambda raw:
                json.loads(raw) == dict(status="io", kind="AlreadyExists", os_code=None))

        # Conversion preserves the listener ID and existing streams.
        s.call("into_polling.3", result=None)
        s.error("accept.3", code=3, diagnostic=b"unsupported operation")
        s.call("try_accept.3", result=dict(status="idle"))
        s.call("connect_tcp", request, handle(6, peer=tcp))
        s.call("try_accept.3", result=accepted(7))
        s.call("close.3", result=None)
        s.error("try_accept.3", diagnostic=b"unknown network handle")
        for server, client, data in [(5, 4, b"A"), (7, 6, b"B")]:
            s.call(f"send.{server}", data, 1)
            s.call(f"flush.{server}", result=None)
            s.call(f"recv.{client}", 1, data)
            s.call(f"close.{server}", result=None)
            s.call(f"recv.{client}", 1, b"")
            s.call(f"close.{client}", result=None)

        # Pipeline two RTSP messages. A reserved response header must yield
        # the host's empty success, then the same stream must recover.
        request = dict(address=rtsp, purpose="Session")
        s.call("serve_rtsp", request, handle(8, local=rtsp))
        s.call("try_accept.8", result=dict(status="idle"))
        s.call("connect_tcp", request, handle(9, peer=rtsp))
        s.call("try_accept.8", result=accepted(10))
        wire = (b"OPTIONS * RTSP/1.0\r\nCSeq: 7\r\n\r\n"
                b"SET_PARAMETER /preview RTSP/1.0\r\nCSeq: 8\r\nContent-Length: 2\r\n\r\n\x00\xff")
        s.call("send.9", wire, len(wire))
        s.peer("network.rtsp_reply", dict(id=10, method="OPTIONS", target="*", cseq=7,
               headers=[["CSeq", "7"]], body=[]), dict(headers=[["CSeq", "99"]]))
        s.call("serve_next.10", result=dict(status="degraded",
               reason="RTSP callback failed or returned invalid data",
               effect="Host sent an empty successful response"))
        s.call("recv.9", 256, b"RTSP/1.0 200 OK\r\nCSeq: 7\r\nContent-Length: 0\r\n\r\n")
        s.peer("network.rtsp_reply", dict(id=10, method="SET_PARAMETER", target="/preview", cseq=8,
               headers=[["CSeq", "8"], ["Content-Length", "2"]], body=[0, 255]),
               dict(headers=[["Session", "preview"]], body=[255, 0]))
        s.call("serve_next.10", result=dict(status="ok"))
        s.call("recv.9", 256, b"RTSP/1.0 200 OK\r\nCSeq: 8\r\nContent-Length: 2\r\nSession: preview\r\n\r\n\xff\x00")
        s.call("close.9", result=None)
        s.call("serve_next.10", result=dict(status="eof"))
        s.call("close.10", result=None)
        s.call("close.8", result=None)
        s.run(subset=True)


def governed_exchange(Scenario):
    # Use the consumer's bound network to connect to its governed listener.
    # The one-byte fixture envelopes avoid any TCP segmentation assumptions.
    with reserved_address() as address:
        s = Scenario("admission", dict(plugin=PLUGIN))
        s.peer("admission.grants", PLUGIN, dict(bind=address, peers=[HOST], purpose="Preview"))
        s.call("exchange.listen", result=dict(status="listening", local=address))
        s.error("exchange.listen", diagnostic=b"already listening")
        s.call("exchange.serve", result=dict(status="idle", callback_failed=False))
        s.peer("network.grants", {}, dict(plugin=PLUGIN, tcp=[address]))
        s.call("network.open", result=None)
        request = wire(dict(address=address, purpose="Client"))
        s.call("network.call", b"connect_tcp\n" + request, handle(1, peer=address))
        s.call("network.call", b"send.1\n\x80", 1)

        peer = None

        def begin(raw):
            nonlocal peer
            peer = json.loads(raw)
            host, _, port = peer.rpartition(":")
            return host == HOST and 0 < int(port) <= 65535

        def prepare(raw):
            request = json.loads(raw)
            target = request.pop("admission")
            return (request == dict(peer=peer, method="OPTIONS", target="*", cseq=5,
                                    headers=[["CSeq", "5"]], body=[])
                    and target["kind"] == "request" and target["serial"] > 1)

        s.peer("admission.begin", begin)
        s.peer("admission.open", b"\x80", b"OPTIONS * RTSP/1.0\r\nCSeq: 5\r\n\r\n")
        s.peer("admission.prepare", prepare, dict(op="begin", stage="capture"))
        s.peer("admission.prepare", dict(result=True, pending=True),
               dict(op="reply", body=[0, 255], after_write=True))
        s.peer("admission.seal", b"RTSP/1.0 200 OK\r\nCSeq: 5\r\nContent-Length: 2\r\n\r\n\x00\xff", b"\x81")
        s.peer("admission.written")
        s.call("exchange.serve", result=dict(status="served", callback_failed=False))
        s.call("network.call", b"recv.1\n1", b"\x81")
        s.call("network.call", b"recv.1\n1", b"")
        s.call("network.close", result=True)
        s.call("exchange.close", result=True)
        s.run(subset=True)


def worker_receive(Scenario):
    # The scripted broker holds the worker channel. No UDP socket is opened.
    # The broker's wide handle must be preserved on every read and close.
    address = "127.0.0.1:9002"
    purpose = "Worker preview"
    sender = 2**46 + 7
    s = Scenario("network", dict(worker=True), peer=False)
    s.call("connect_udp", dict(address=address, purpose=purpose), handle(1, peer=address))
    s.error("try_recv.1", 32, code=2, diagnostic=lambda raw:
            json.loads(raw) == dict(status="io", kind="WouldBlock", os_code=None))
    s.call("try_recv.1", 0, b"")
    s.error("recv.1", 0, code=2, diagnostic=lambda raw:
            json.loads(raw) == dict(status="io", kind="InvalidData", os_code=None))
    s.error("recv.1", 65536, diagnostic=b"read size must be 0..65535")
    s.call("try_recv.1", 16, b"")
    s.call("try_recv.1", 2, b"\x00\xff")
    s.call("send.1", b"\xfe\x00", 2)
    s.call("flush.1", result=None)
    s.call("recv.1", 4, b"done")
    s.call("close.1", result=None)
    # Neither zero-capacity TCP call should issue a broker read.
    s.call("connect_tcp", dict(address=address, purpose=purpose), handle(2, peer=address))
    s.call("recv.2", 0, b"")
    s.call("try_recv.2", 0, b"")
    s.call("close.2", result=None)
    grant, child = socket.socketpair()
    broker, worker = socket.socketpair()
    with grant, child, broker, worker:
        socket.send_fds(grant, [b"N"], [worker.fileno()])
        worker.close()
        broker.settimeout(2)
        # WouldBlock, empty, oversize, empty, then two bytes.
        polling = pack(">iiiii", -2, 0, -7, 0, 2) + b"\x00\xff"
        # Acknowledge the send, answer one blocking read and open TCP.
        broker.sendall(_frame({"Ok": sender}) + polling + pack(">ii", 0, 4) + b"done"
                       + _frame({"Ok": sender + 1}))
        broker.shutdown(socket.SHUT_WR)
        with patch.dict(os.environ, STREAMING_STREAMING_CHANNEL="1", STREAMING_STREAMING_RECEIVE="1",
                        STREAMING_SCOPED_NETWORK="0"):
            s.run(subset=True, stderr=child)
        expected = b"\x01" + _frame(dict(Open=dict(transport="Udp", peer=address, purpose=purpose)))
        expected += b"".join(pack(">BQH", 3, sender, size) for size in (32, 0, 0, 16, 2))
        expected += pack(">BQH", 2, sender, 2) + b"\xfe\x00"
        expected += pack(">BQH", 3, sender, 4)
        expected += b"\x01" + _frame(dict(Close=dict(id=sender)))
        expected += b"\x01" + _frame(dict(Open=dict(transport="Tcp", peer=address, purpose=purpose)))
        expected += b"\x01" + _frame(dict(Close=dict(id=sender + 1)))
        with broker.makefile("rb") as stream:
            assert stream.read(len(expected) + 1) == expected
