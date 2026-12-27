"""Linux loopback only. Both ends of each connection use the consumer's SDK."""
from contextlib import contextmanager
import json
import socket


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
