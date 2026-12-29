//! Every address comes from a bound local socket. The approvals and fresh
//! test-only Ed25519 verification pin never refer to a system trust store.
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, UdpSocket},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use streaming_host_plugins::{
    Error,
    interfaces::{PeerGrant, WorkerMedia},
    sdk::{
        network::{Network, Purpose},
        privileges::NetworkTransport,
    },
    services::{
        Evidence, HostEvidence, MemoryAuditRecorder, NetworkHost, PluginNetworkFinding as Finding,
        PluginNetworkGrants, PluginNetworkOperation as Operation, StderrEmergencyLog,
    },
};

const TIMEOUT: Duration = Duration::from_secs(10);
const LOOPBACK: (Ipv4Addr, u16) = (Ipv4Addr::LOCALHOST, 0);

struct Pair {
    tcp: TcpListener,
    udp: UdpSocket,
}

impl Pair {
    fn new() -> io::Result<Self> {
        let tcp = TcpListener::bind(LOOPBACK)?;
        let udp = UdpSocket::bind(LOOPBACK)?;
        tcp.set_nonblocking(true)?;
        udp.set_nonblocking(true)?;
        Ok(Self { tcp, udp })
    }

    fn idle(&self) {
        assert_eq!(
            self.tcp.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(
            self.udp.recv_from(&mut [0; 64]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    fn respond(
        &self,
        key: &SigningKey,
        challenges: [[u8; 32]; 2],
        stopped: &AtomicBool,
    ) -> io::Result<()> {
        let (mut tcp, from) = wait_for(stopped, || self.tcp.accept())?;
        assert!(from.ip().is_loopback());
        tcp.set_nonblocking(false)?;
        tcp.set_read_timeout(Some(TIMEOUT))?;
        tcp.set_write_timeout(Some(TIMEOUT))?;
        let mut proof = [0; 32];
        tcp.read_exact(&mut proof)?;
        assert_eq!(proof, challenges[0]);
        tcp.write_all(&key.sign(&proof).to_bytes())?;
        assert_eq!(
            tcp.read(&mut [0])?,
            0,
            "worker did not close its TCP endpoint"
        );

        let mut datagram = [0; 64];
        let (length, from) = wait_for(stopped, || self.udp.recv_from(&mut datagram))?;
        assert!(from.ip().is_loopback());
        assert_eq!(&datagram[..length], challenges[1]);
        assert_eq!(
            self.udp
                .send_to(&key.sign(&datagram[..length]).to_bytes(), from)?,
            64
        );
        Ok(())
    }

    fn addresses(&self) -> io::Result<[SocketAddr; 2]> {
        Ok([self.tcp.local_addr()?, self.udp.local_addr()?])
    }
}

fn wait_for<T>(stopped: &AtomicBool, mut poll: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let limit = Instant::now() + TIMEOUT;
    loop {
        match poll() {
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock
                    && !stopped.load(Ordering::Acquire)
                    && Instant::now() < limit =>
            {
                thread::sleep(Duration::from_millis(2))
            }
            result => return result,
        }
    }
}

pub(super) struct Peers {
    granted: Pair,
    refused: Pair,
}

impl Peers {
    // A direct host adapter can inspect its local endpoint. Compare that
    // value with the packet source; the worker ABI separately checks that
    // only the approved remote peer is disclosed.
    pub(super) fn direct_udp(&self) -> Result<(), Error> {
        let audit = std::sync::Arc::new(MemoryAuditRecorder::new(1.try_into()?));
        let host = NetworkHost::new(audit, std::sync::Arc::new(StderrEmergencyLog));
        let peer = self.granted.udp.local_addr()?;
        let mut grants = PluginNetworkGrants::default();
        grants.allow_udp_connect(peer);
        let network = host.plugin_network("fixture.reference", grants);
        let endpoint = network.connect_udp(peer, &Purpose::new("direct loopback control")?)?;
        let mut packet = [0; 32];
        getrandom::fill(&mut packet)?;
        assert_eq!(endpoint.send(&packet)?, packet.len());
        let mut data = [0; 64];
        let (n, source) = wait_for(&AtomicBool::new(false), || {
            self.granted.udp.recv_from(&mut data)
        })?;
        assert_eq!(source, endpoint.local_addr());
        assert_eq!(&data[..n], packet);
        self.granted.udp.send_to(&packet, source)?;
        data.fill(0);
        let n = endpoint.recv(&mut data)?;
        assert_eq!(&data[..n], packet);
        self.idle();
        Ok(())
    }

    pub(super) fn new() -> io::Result<Self> {
        Ok(Self {
            granted: Pair::new()?,
            refused: Pair::new()?,
        })
    }

    pub(super) fn media(&self, named: bool) -> io::Result<WorkerMedia> {
        let [tcp, udp] = self.granted.addresses()?;
        Ok(if named {
            WorkerMedia {
                peers: vec![
                    PeerGrant {
                        name: "challenge".into(),
                        transport: NetworkTransport::Tcp,
                        peer: tcp,
                    },
                    PeerGrant {
                        name: "challenge".into(),
                        transport: NetworkTransport::Udp,
                        peer: udp,
                    },
                ],
                ..Default::default()
            }
        } else {
            WorkerMedia {
                tcp_peers: vec![tcp],
                udp_peers: vec![udp],
                ..Default::default()
            }
        })
    }

    pub(super) fn idle(&self) {
        self.granted.idle();
        self.refused.idle();
    }

    pub(super) fn exchange(
        &self,
        audit: &MemoryAuditRecorder,
        owner: &str,
        scoped: bool,
        allowed: bool,
        run: impl FnOnce(&Value) -> Result<Value, Error>,
    ) -> Result<(), Error> {
        let mut seed = [0; 32];
        getrandom::fill(&mut seed)?;
        let key = SigningKey::from_bytes(&seed);
        let mut challenges = [[0; 32]; 2];
        for challenge in &mut challenges {
            getrandom::fill(challenge)?;
        }
        let mut lanes = Vec::new();
        for (pair, selected) in [(&self.refused, false), (&self.granted, true)] {
            for (index, peer) in pair.addresses()?.into_iter().enumerate() {
                let kind = if index == 0 { "tcp" } else { "udp" };
                let role = if selected { "selected" } else { "other" };
                lanes.push(json!({
                    "peer":peer,"purpose":format!("channel test {role} {kind}"),
                    "udp":index==1,"allowed":selected && allowed,
                    "challenge":challenges[index]
                }));
            }
        }
        let task = json!({"lanes":lanes,"pin":key.verifying_key().to_bytes(),"scoped":scoped});
        let start = audit.snapshot()?.len();
        let stopped = AtomicBool::new(false);
        let replies = thread::scope(|s| -> Result<Value, Error> {
            let responder =
                allowed.then(|| s.spawn(|| self.granted.respond(&key, challenges, &stopped)));
            let result = run(&task);
            stopped.store(true, Ordering::Release);
            let replies = result?;
            if let Some(responder) = responder {
                responder.join().unwrap()?;
            }
            Ok(replies)
        })?;
        self.idle();
        let events = audit.snapshot()?;
        let fresh = &events[start..];
        assert_eq!(fresh.len(), lanes.len());
        assert_eq!(replies.as_array().unwrap().len(), lanes.len());
        for (i, (lane, event)) in lanes.iter().zip(fresh).enumerate() {
            assert_eq!(event.origin.plugin.as_deref(), Some(owner));
            let Evidence::Host(HostEvidence::PluginNetwork {
                operation,
                purpose,
                finding,
            }) = &event.evidence
            else {
                panic!("missing network decision");
            };
            assert_eq!(lane["purpose"], purpose.as_str());
            let peer = serde_json::from_value(lane["peer"].clone())?;
            let expected = if lane["udp"] == true {
                Operation::ConnectUdp { peer }
            } else {
                Operation::ConnectTcp { peer }
            };
            assert_eq!(*operation, expected);
            if lane["allowed"] == true {
                assert_eq!(*finding, Finding::GrantMatched);
                assert_eq!(replies[i], json!({"verified":true}));
            } else {
                assert_eq!(*finding, Finding::GrantMissing);
                assert_eq!(
                    replies[i],
                    json!({"status":"denied","reason":event.condition.reason.as_str(),"audit_id":event.id.get()})
                );
            }
        }
        Ok(())
    }
}
