use super::*;
use serde_json::Value;
use std::net::{Shutdown, TcpStream, UdpSocket};
use std::time::Duration;

fn invoke(session: &mut dyn Endpoint, op: &str, input: Value) -> Value {
    let output = session.call(op, &json(input).unwrap()).unwrap();
    parse(&output).unwrap()
}

#[cfg(not(any(target_os = "linux", windows)))]
#[test]
fn unavailable_worker_method_is_not_a_socket_handle() {
    let mut session = open(b"{}", None).unwrap();
    let err = session.call("worker.serve", b"").unwrap_err();
    assert_eq!(err.code, Error::unsupported().code);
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
    // A zero-capacity host receive must not discard the pending datagram.
    assert!(session.call("recv.1", b"0").is_err());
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
        json(
            object!({"plugin":"fixture","listeners":[{"bind":addr,"peers":["127.0.0.1"]},{"bind":"127.0.0.1:0","peers":["127.0.0.1"]}]}),
        )
    });
    let mut session = open(b"{}", Some(loader)).unwrap();
    let request = object!({"address":addr,"purpose":"listen"});
    let failure = invoke(&mut *session, "listen_tcp", request);
    assert_eq!(failure["status"], "io");
    let events = invoke(&mut *session, "audit", Value::Null);
    assert_eq!(
        events.as_array().unwrap().last().unwrap()["audit_id"],
        failure["audit_id"]
    );
    // A competing test can claim a released ephemeral port immediately.
    // Keep the occupied address reserved and recover on an independent grant.
    let retry = object!({"address":"127.0.0.1:0","purpose":"listen"});
    assert_eq!(invoke(&mut *session, "listen_tcp", retry)["status"], "ok");
}

#[cfg(target_os = "linux")]
#[test]
fn worker_broker_keeps_the_host_decision() {
    use host::network::streaming::{RECEIVE_ENV, STREAMING_ENV};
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
        let idle = session.call("try_recv.1", b"32").unwrap_err();
        assert_eq!(
            parse::<Value>(idle.message.as_bytes()).unwrap()["kind"],
            "WouldBlock"
        );
        assert_eq!(session.call("send.1", &[0, 255]).unwrap(), b"2");
        // Each worker send has already been acknowledged by the host.
        assert_eq!(session.call("flush.1", b"").unwrap(), b"null");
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
    let loader = Peer::new(move |method, input| match method {
        "network.grants" => json(object!({"plugin":"worker-test","udp":[addr]})),
        "network.worker.read" => {
            let mut buffer = vec![0; parse::<usize>(input)?];
            let n = (&broker).read(&mut buffer)?;
            buffer.truncate(n);
            Ok(buffer)
        }
        "network.worker.write" => json((&broker).write(input)?),
        "network.worker.flush" => {
            (&broker).flush()?;
            Ok(vec![])
        }
        _ => Err(Error::unsupported()),
    });
    let mut network = open(b"{}", Some(loader)).unwrap();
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
    network.call("worker.serve", b"").unwrap();
    assert!(child.wait().unwrap().success());
    echo.join().unwrap();
    assert_eq!(
        invoke(&mut *network, "audit", Value::Null)
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn authority_outlives_source_but_never_transfers_grants() {
    let peer = Peer::new(|_, _| json(object!({"plugin":"first","tcp":["127.0.0.1:9"]})));
    let mut origin = open(b"{}", Some(peer)).unwrap();
    let request = object!({"address":"127.0.0.1:9","purpose":"check"});
    let denial = invoke(&mut *origin, "connect_udp", request.clone());
    let owner = origin.share("network").unwrap();
    drop(origin);
    with_shared(&[owner], || {
        assert!(open(br#"{"worker":true}"#, None).is_err());
        let peer = Peer::new(|_, _| json(object!({"plugin":"second"})));
        let mut second = open(b"{}", Some(peer)).unwrap();
        let next = invoke(&mut *second, "connect_tcp", request);
        assert_eq!(next["status"], "denied");
        assert_ne!(next["audit_id"], denial["audit_id"]);
        let audit = invoke(&mut *second, "audit", Value::Null);
        assert_eq!(audit[0]["plugin"], "first");
        assert_eq!(audit[1]["plugin"], "second");
    });
}

#[test]
fn foreign_transports_require_grants_and_check_lengths() {
    let closed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = closed.clone();
    let peer = Peer::new(move |method, input| match method {
        "network.grants" => {
            json(object!({"plugin":"transport","tcp":["127.0.0.1:1"],"udp":["127.0.0.1:2"]}))
        }
        "network.tcp_open" => {
            assert_eq!(parse::<Value>(input)?["address"], "127.0.0.1:1");
            Ok(vec![])
        }
        "network.udp_open" => json("127.0.0.1:3"),
        "network.recv.1" => Ok(vec![4, 5]),
        "network.send.2" => json(input.len()),
        "network.close.1" | "network.close.2" => {
            observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(vec![])
        }
        _ => panic!("unexpected callback {method}"),
    });
    let mut s = open(b"{}", Some(peer)).unwrap();
    let udp = object!({"address":"127.0.0.1:2","purpose":"udp"});
    let tcp = object!({"address":"127.0.0.1:1","purpose":"tcp"});
    assert_eq!(
        invoke(&mut *s, "connect_tcp_with", udp.clone())["status"],
        "denied"
    );
    assert_eq!(invoke(&mut *s, "connect_tcp_with", tcp)["id"], 1);
    assert!(s.call("recv.1", b"1").is_err());
    assert_eq!(s.call("recv.1", b"2").unwrap(), [4, 5]);
    assert_eq!(
        invoke(&mut *s, "connect_udp_with", udp)["local"],
        "127.0.0.1:3"
    );
    assert_eq!(s.call("send.2", b"packet").unwrap(), b"6");
    s.call("close.2", b"").unwrap();
    drop(s);
    assert_eq!(closed.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[test]
fn listener_upgrade_requires_one_host_approval() {
    let first = std::sync::atomic::AtomicBool::new(true);
    let peer = Peer::new(move |method, _| match method {
        "network.grants" => json(
            object!({"plugin":"test","listeners":[{"bind":"127.0.0.1:0","peers":["127.0.0.1"]}]}),
        ),
        "network.authorize_upgrade" => {
            json(!first.swap(false, std::sync::atomic::Ordering::SeqCst))
        }
        _ => Err(Error::unsupported()),
    });
    let mut s = open(b"{}", Some(peer)).unwrap();
    let req = object!({"address":"127.0.0.1:0","purpose":"service"});
    let listener = invoke(&mut *s, "listen_tcp", req.clone());
    let _client = TcpStream::connect(listener["local"].as_str().unwrap()).unwrap();
    assert_eq!(invoke(&mut *s, "accept.1", Value::Null)["id"], 2);
    assert!(s.call("upgrade_tcp.2", b"").is_err());
    s.call("upgrade_tcp.2", b"").unwrap();
    assert!(s.call("upgrade_tcp.2", b"").is_err());
    let other = invoke(&mut *s, "listen_persistent_tcp", req);
    let _other_client = TcpStream::connect(other["local"].as_str().unwrap()).unwrap();
    assert_eq!(invoke(&mut *s, "accept.3", Value::Null)["id"], 4);
    assert!(s.call("upgrade_tcp.4", b"").is_err());
}

#[test]
fn rtsp_header_lookup_is_scoped_to_the_exchange() {
    let request = RtspRequest {
        method: "OPTIONS".into(),
        target: "*".into(),
        cseq: 1,
        headers: vec![host::rtsp::Header::new("Demo", "one").unwrap()],
        body: vec![],
    };
    let peer = Peer::new(|_, _| {
        assert_eq!(service("header", br#""demo""#)?, br#""one""#);
        assert!(service("header", br#""bad name""#).is_err());
        json(object!({"headers":[["Public","OPTIONS"]]}))
    });
    assert_eq!(
        rtsp_reply(&peer, 4, &request).unwrap().headers()[0].value(),
        "OPTIONS"
    );
    assert!(service("header", br#""demo""#).is_err());
}

#[test]
fn missing_interface_information_cannot_grant_a_lan() {
    let peer = Peer::new(|method, input| {
        assert_eq!(method, "network.netmask");
        match parse::<String>(input)?.as_str() {
            "192.168.1.5" => json("255.255.255.0"),
            "192.168.1.6" => json("bad mask"),
            _ => Err(Error::failed("unavailable")),
        }
    });
    let lookup = netmask(&peer);
    assert_eq!(
        lookup(Ipv4Addr::new(192, 168, 1, 5)),
        Some(Ipv4Addr::new(255, 255, 255, 0))
    );
    assert_eq!(lookup(Ipv4Addr::new(192, 168, 1, 6)), None);
    assert_eq!(lookup(Ipv4Addr::new(192, 168, 1, 7)), None);
}

#[test]
fn validate_request_headers_separately_from_response_framing() {
    let mut s = open(b"{}", None).unwrap();
    assert_eq!(
        invoke(&mut *s, "rtsp.header", object!(["CSeq", "7"])),
        object!(["CSeq", "7"])
    );
    assert_eq!(invoke(&mut *s, "rtsp.is_token", object!("bad name")), false);
    assert!(
        s.call("rtsp.response", br#"{"headers":[["CSeq","7"]]}"#)
            .is_err()
    );
    assert_eq!(
        invoke(&mut *s, "rtsp.response", object!({"body":[1]})),
        object!({"headers":[],"body":[1]})
    );
}

#[test]
fn c_boundary_preserves_denial_receipts_across_authority_transfer() {
    use crate::{
        Reply, collect, streaming_call_v1, streaming_close_v1, streaming_open_shared_v1,
        streaming_open_v1, streaming_release_shared_v1, streaming_share_v1,
    };
    use std::ptr;
    let domain = "network".as_bytes().into();
    let empty = "".as_bytes().into();
    let mut endpoint = ptr::null_mut();
    let mut owner = ptr::null_mut();
    let mut reply = Reply::default();
    let writer = ptr::from_mut(&mut reply).cast();
    // SAFETY: synchronous writes use one stack Reply, spans are static and
    // both endpoints and the owner are consumed exactly once on this thread.
    unsafe {
        assert_eq!(
            streaming_open_v1(
                domain,
                empty,
                ptr::null(),
                &mut endpoint,
                Some(collect),
                writer
            ),
            0
        );
        let payload = br#"{"address":"127.0.0.1:9","purpose":"C ABI test"}"#;
        assert_eq!(
            streaming_call_v1(
                endpoint,
                "connect_udp".as_bytes().into(),
                payload.as_slice().into(),
                Some(collect),
                writer
            ),
            0
        );
        let denial: Value = parse(reply.value.take().unwrap().as_slice()).unwrap();
        assert_eq!(denial["status"], "denied");
        let writer = ptr::from_mut(&mut reply).cast();
        assert_eq!(
            streaming_share_v1(endpoint, domain, &mut owner, Some(collect), writer),
            0
        );
        assert_eq!(streaming_close_v1(endpoint), 0);
        assert_eq!(
            streaming_open_shared_v1(
                domain,
                empty,
                ptr::null(),
                &owner.cast_const(),
                1,
                &mut endpoint,
                Some(collect),
                writer
            ),
            0
        );
        streaming_release_shared_v1(owner);
        assert_eq!(
            streaming_call_v1(
                endpoint,
                "audit".as_bytes().into(),
                empty,
                Some(collect),
                writer
            ),
            0
        );
        assert_eq!(streaming_close_v1(endpoint), 0);
        let receipts: Value = parse(&reply.value.unwrap()).unwrap();
        assert_eq!(receipts[0]["audit_id"], denial["audit_id"]);
        assert_eq!(receipts[0]["reason"], denial["reason"]);
        assert!(!reply.invalid);
    }
}

#[test]
fn worker_tcp_idle_read_leaves_other_operations_available() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let mut grants = PluginNetworkGrants::default();
    grants.allow_tcp_connect(addr);
    let audit = Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(8).unwrap()));
    let host = NetworkHost::new(audit, Arc::new(StderrEmergencyLog));
    let authority = host.plugin_network("fixture", grants);
    let worker = authority.worker_transport();
    let mut client = worker
        .connect_tcp(addr, &Purpose::new("worker stream").unwrap())
        .unwrap();
    let (mut server, _) = listener.accept().unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut bytes = [0; 3];
    assert_eq!(
        client.read(&mut bytes).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    client.write_all(b"abc").unwrap();
    server.read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes, b"abc");
}
