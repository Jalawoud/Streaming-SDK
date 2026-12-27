use super::*;
use serde_json::Value;
use std::net::{Shutdown, TcpStream, UdpSocket};
use std::time::Duration;

fn invoke(session: &mut dyn Endpoint, op: &str, input: Value) -> Value {
    let output = session.call(op, &json(input).unwrap()).unwrap();
    parse(&output).unwrap()
}

#[test]
fn identities_and_grants_cannot_be_supplied_by_requests() {
    assert!(open(br#"{"plugin":"self","udp":["127.0.0.1:1"]}"#, None).is_err());
    let mut session = open(b"{}", None).unwrap();
    for payload in [
        object!({"address":"127.0.0.1:9","purpose":"read","plugin":"owner"}),
        object!({"address":"127.0.0.1:9","purpose":"bad\ntext"}),
        object!({"address":"localhost:9","purpose":"read"}),
    ] {
        assert!(
            session
                .call("connect_tcp", &json(payload).unwrap())
                .is_err()
        );
    }
    for op in ["connect_udp", "connect_tcp", "listen_tcp", "serve_rtsp"] {
        let denied = invoke(
            &mut *session,
            op,
            object!({"address":"127.0.0.1:9","purpose":"  status  "}),
        );
        assert_eq!(denied["status"], "denied");
        let events = invoke(&mut *session, "audit", Value::Null);
        let receipt = events.as_array().unwrap().last().unwrap();
        assert_eq!(receipt["purpose"], "status");
        assert_eq!(receipt["plugin"], "unprovisioned");
        assert_eq!(receipt["audit_id"], denied["audit_id"]);
        assert_eq!(receipt["reason"], denied["reason"]);
    }
}

#[test]
fn rtsp_reply_cannot_control_host_framing() {
    let request = RtspRequest {
        method: "OPTIONS".into(),
        target: "*".into(),
        cseq: 34,
        headers: vec![],
        body: vec![],
    };
    for reply in [
        object!({"status":403}),
        object!({"headers":[["CSeq","1"]]}),
        object!({"headers":[["Public","a\r\nConnection: close"]]}),
        object!({"body":vec![1;host::rtsp::MAX_BODY_BYTES+1]}),
    ] {
        let peer = Peer::new(move |_, _| json(&reply));
        assert!(rtsp_reply(&peer, 4, &request).is_err());
    }
}

#[test]
fn rtsp_response_and_clean_end_are_distinct() {
    let peer = Peer::new(|method, bytes| match method {
        "network.grants" => json(
            object!({"plugin":"fixture","rtsp":[{"bind":"127.0.0.1:0","peers":["127.0.0.1"]}]}),
        ),
        "network.rtsp_reply" => {
            let request: Value = parse(bytes)?;
            assert_eq!(request["method"], "OPTIONS");
            match request["cseq"].as_u64().unwrap() {
                7 => json(object!({"headers":[["Public","OPTIONS"]],"body":[65]})),
                8 => Err(Error::failed("unavailable")),
                _ => panic!("unexpected RTSP request"),
            }
        }
        _ => panic!("unexpected callback"),
    });
    let mut session = open(b"{}", Some(peer)).unwrap();
    let bound = invoke(
        &mut *session,
        "serve_rtsp",
        object!({"address":"127.0.0.1:0","purpose":"Preview"}),
    );
    let local = bound["local"].as_str().unwrap();
    assert_eq!(
        invoke(&mut *session, "try_accept.1", Value::Null)["status"],
        "idle"
    );
    let mut client = TcpStream::connect(local).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    assert_eq!(
        invoke(&mut *session, "try_accept.1", Value::Null)["status"],
        "ok"
    );
    client
        .write_all(b"OPTIONS * RTSP/1.0\r\nCSeq: 7\r\n\r\nOPTIONS * RTSP/1.0\r\nCSeq: 8\r\n\r\n")
        .unwrap();
    client.shutdown(Shutdown::Write).unwrap();
    for status in ["ok", "degraded", "eof"] {
        assert_eq!(
            invoke(&mut *session, "serve_next.2", Value::Null)["status"],
            status
        );
    }
    let mut response = String::new();
    client.read_to_string(&mut response).unwrap();
    assert!(response.contains("CSeq: 7\r\n"));
    assert!(response.contains("Public: OPTIONS\r\n"));
    assert!(response.contains("\r\n\r\nARTSP/1.0 200 OK\r\n"));
    assert!(response.contains("CSeq: 8\r\n"));
    assert!(response.ends_with("\r\n\r\n"));
}

#[test]
fn approved_udp_preserves_empty_datagrams_and_handles() {
    let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
    receiver
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let addr = receiver.local_addr().unwrap();
    let peer = Peer::new(move |_, _| json(object!({"plugin":"test","udp":[addr]})));
    let mut session = open(b"{}", Some(peer)).unwrap();
    let req = object!({"address":addr,"purpose":"send test"});
    assert_eq!(
        invoke(&mut *session, "connect_tcp", req.clone())["status"],
        "denied"
    );
    assert_eq!(invoke(&mut *session, "connect_udp", req)["id"], 1);
    assert_eq!(session.call("send.1", b"").unwrap(), b"0");
    let (n, peer) = receiver.recv_from(&mut [0; 1]).unwrap();
    assert_eq!(n, 0);
    receiver.send_to(&[0, 255], peer).unwrap();
    assert_eq!(session.call("recv.1", b"8").unwrap(), [0, 255]);
    session.call("close.1", b"").unwrap();
    assert!(session.call("send.1", b"x").is_err());
}

#[test]
fn polling_listener_receives_bytes_only_after_peer_check() {
    let peer = Peer::new(|_, _| {
        json(
            object!({"plugin":"fixture","listeners":[{"bind":"127.0.0.1:0","peers":["127.0.0.1"]}]}),
        )
    });
    let mut session = open(b"{}", Some(peer)).unwrap();
    let bound = invoke(
        &mut *session,
        "listen_tcp",
        object!({"address":"127.0.0.1:0","purpose":"service"}),
    );
    session.call("into_polling.1", b"").unwrap();
    assert_eq!(
        invoke(&mut *session, "try_accept.1", Value::Null)["status"],
        "idle"
    );
    let mut client = TcpStream::connect(bound["local"].as_str().unwrap()).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    assert_eq!(invoke(&mut *session, "try_accept.1", Value::Null)["id"], 2);
    client.write_all(b"x").unwrap();
    assert_eq!(session.call("recv.2", b"1").unwrap(), b"x");
    assert_eq!(session.call("send.2", b"z").unwrap(), b"1");
    let mut reply = [0u8];
    client.read_exact(&mut reply).unwrap();
    assert_eq!(&reply, b"z");
}

#[test]
fn transport_failure_keeps_the_receipt_and_recovers() {
    let in_use = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = in_use.local_addr().unwrap();
    let loader = Peer::new(move |_, _| {
        json(object!({"plugin":"fixture","listeners":[{"bind":addr,"peers":["127.0.0.1"]}]}))
    });
    let mut session = open(b"{}", Some(loader)).unwrap();
    let request = object!({"address":addr,"purpose":"listen"});
    let failure = invoke(&mut *session, "listen_tcp", request.clone());
    assert_eq!(failure["status"], "io");
    let events = invoke(&mut *session, "audit", Value::Null);
    assert_eq!(
        events.as_array().unwrap().last().unwrap()["audit_id"],
        failure["audit_id"]
    );
    drop(in_use);
    assert_eq!(invoke(&mut *session, "listen_tcp", request)["status"], "ok");
}

#[cfg(target_os = "linux")]
#[test]
fn worker_broker_keeps_the_host_decision() {
    use host::network::streaming::{RECEIVE_ENV, STREAMING_ENV, serve};
    use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
    use std::io::IoSlice;
    use std::mem::MaybeUninit;
    use std::os::fd::{AsFd, OwnedFd};
    use std::os::unix::net::UnixStream;
    use std::process::{Command, Stdio};
    const FIXTURE: &str = "STREAMING_ABI_TEST_WORKER";
    if let Ok(addr) = std::env::var(FIXTURE) {
        let mut session = open(br#"{"worker":true}"#, None).unwrap();
        let request = object!({"address":addr,"purpose":"worker fixture"});
        let denied = invoke(&mut *session, "connect_tcp", request.clone());
        assert_eq!(denied["status"], "denied");
        assert!(denied["audit_id"].is_u64());
        assert_eq!(invoke(&mut *session, "connect_udp", request)["id"], 1);
        assert_eq!(session.call("send.1", &[0, 255]).unwrap(), b"2");
        assert_eq!(session.call("recv.1", b"32").unwrap(), b"reply");
        session.call("close.1", b"").unwrap();
        return;
    }
    // Use a child so only the fixture owns the SDK's process-global worker channel.
    let (control, child_control) = UnixStream::pair().unwrap();
    let (broker, channel) = UnixStream::pair().unwrap();
    broker
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
    receiver
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let addr = receiver.local_addr().unwrap();
    let echo = std::thread::spawn(move || {
        let mut packet = [0; 2];
        let (n, source) = receiver.recv_from(&mut packet).unwrap();
        assert_eq!(n, 2);
        assert_eq!(packet, [0, 255]);
        receiver.send_to(b"reply", source).unwrap();
    });
    let mut grants = PluginNetworkGrants::default();
    grants.allow_udp_connect(addr);
    let audit = Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(8).unwrap()));
    let host = NetworkHost::new(audit.clone(), Arc::new(StderrEmergencyLog));
    let network = host.plugin_network("worker-test", grants);
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["worker_broker_keeps_the_host_decision", "--nocapture"])
        .env(FIXTURE, addr.to_string())
        .env(STREAMING_ENV, "1")
        .env(RECEIVE_ENV, "1")
        .stderr(Stdio::from(OwnedFd::from(child_control)))
        .spawn()
        .unwrap();
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut ancillary = SendAncillaryBuffer::new(&mut space);
    let fds = [channel.as_fd()];
    assert!(ancillary.push(SendAncillaryMessage::ScmRights(&fds)));
    assert_eq!(
        sendmsg(
            &control,
            &[IoSlice::new(b"N")],
            &mut ancillary,
            SendFlags::NOSIGNAL
        )
        .unwrap(),
        1
    );
    drop(channel);
    serve(broker, &network).unwrap();
    assert!(child.wait().unwrap().success());
    echo.join().unwrap();
    assert_eq!(audit.snapshot().unwrap().len(), 2);
}
