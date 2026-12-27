use super::*;
use host::{
    network::{Network, NetworkResult, Purpose, TcpConnection, UdpConnection},
    privileges::NetworkTransport,
    rtsp::RtspServer,
};
use sandbox::peers::{NamedNetwork, PeerGrant};
use services::{
    MemoryAuditRecorder, NetworkHost, PluginNetwork, PluginNetworkGrants, StderrEmergencyLog,
};
use std::{io, net::SocketAddr, num::NonZeroUsize};

pub(super) fn audit_log() -> Arc<MemoryAuditRecorder> {
    Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(256).unwrap()))
}
pub(super) fn audit(recorder: &MemoryAuditRecorder) -> Result<Vec<u8>> {
    let events = recorder.snapshot().map_err(Error::failed)?;
    json(events.iter().map(|e|json!({"audit_id":e.id.get(),"plugin":e.origin.plugin,"reason":e.condition.reason.as_str()})).collect::<Vec<_>>())
}
pub(super) fn provision(
    peers: Vec<PeerGrant>,
    live: Mediator,
    audit: Arc<MemoryAuditRecorder>,
) -> NamedNetwork {
    NamedNetwork {
        peers,
        provision: Box::new(move |selected| {
            let host = NetworkHost::new(audit, Arc::new(StderrEmergencyLog));
            let mut grants = PluginNetworkGrants::default();
            for peer in selected {
                match peer.transport {
                    NetworkTransport::Udp => grants.allow_udp_connect(peer.peer),
                    NetworkTransport::Tcp => grants.allow_tcp_connect(peer.peer),
                }
            }
            let scoped = Scoped {
                allowed: host.plugin_network(&live.binding().owner, grants),
                denied: host.plugin_network(&live.binding().owner, PluginNetworkGrants::default()),
                live: live.clone(),
            };
            Ok(sandbox::NetworkChannel {
                handler: Box::new(scoped),
                retire: Box::new(move || {
                    live.revoke();
                    None
                }),
            })
        }),
    }
}
struct Scoped {
    allowed: PluginNetwork,
    denied: PluginNetwork,
    live: Mediator,
}
impl Scoped {
    fn network(&self) -> &PluginNetwork {
        if self.live.active() {
            &self.allowed
        } else {
            &self.denied
        }
    }
}
impl Network for Scoped {
    fn connect_tcp(
        &self,
        peer: SocketAddr,
        purpose: &Purpose,
    ) -> NetworkResult<Box<dyn TcpConnection>> {
        let stream = self.network().connect_tcp(peer, purpose)?;
        Ok(Box::new(Leased(stream, self.live.clone())))
    }
    fn connect_udp(
        &self,
        peer: SocketAddr,
        purpose: &Purpose,
    ) -> NetworkResult<Box<dyn UdpConnection>> {
        let socket = self.network().connect_udp(peer, purpose)?;
        Ok(Box::new(Leased(socket, self.live.clone())))
    }
    fn serve_rtsp(
        &self,
        bind: SocketAddr,
        purpose: &Purpose,
    ) -> NetworkResult<Box<dyn RtspServer>> {
        self.denied.serve_rtsp(bind, purpose)
    }
}
struct Leased<T>(T, Mediator);
impl<T> Leased<T> {
    fn check(&self) -> io::Result<()> {
        if self.1.active() {
            Ok(())
        } else {
            Err(io::ErrorKind::ConnectionAborted.into())
        }
    }
}
impl Read for Leased<Box<dyn TcpConnection>> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.check()?;
        let n = self.0.read(b)?;
        self.check()?;
        Ok(n)
    }
}
impl Write for Leased<Box<dyn TcpConnection>> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.check()?;
        self.0.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.check()?;
        self.0.flush()
    }
}
impl UdpConnection for Leased<Box<dyn UdpConnection>> {
    fn local_addr(&self) -> SocketAddr {
        self.0.local_addr()
    }
    fn send(&self, b: &[u8]) -> io::Result<usize> {
        self.check()?;
        self.0.send(b)
    }
    fn recv(&self, b: &mut [u8]) -> io::Result<usize> {
        self.check()?;
        let n = self.0.recv(b)?;
        self.check()?;
        Ok(n)
    }
}

#[test]
#[ignore = "requires loopback UDP sockets"]
fn exact_peer_only_and_revocable() {
    let peer: SocketAddr = "127.0.0.1:45781".parse().unwrap();
    let selected = vec![PeerGrant {
        transport: NetworkTransport::Udp,
        name: "audio".into(),
        peer,
    }];
    let grants = PeerGrant::operations(&selected).unwrap();
    let mut policy = Policy::default();
    policy
        .register(grants[0].clone(), Access::Ordinary)
        .unwrap();
    let live = policy
        .activate(
            Binding {
                owner: "example.audio".into(),
                scope: "seat".into(),
                revision: 1,
            },
            &Request {
                required: grants.clone(),
                ..Default::default()
            },
            grants,
        )
        .unwrap();
    let audit = audit_log();
    let named = provision(selected.clone(), live.clone(), audit.clone());
    let channel = (named.provision)(selected).unwrap();
    let purpose = Purpose::new("test media").unwrap();
    assert!(matches!(
        channel.handler.connect_tcp(peer, &purpose),
        Err(host::network::NetworkError::Denied { .. })
    ));
    assert!(matches!(
        channel
            .handler
            .connect_udp("127.0.0.1:45782".parse().unwrap(), &purpose),
        Err(host::network::NetworkError::Denied { .. })
    ));
    assert!(!audit.snapshot().unwrap().is_empty());
    let socket = channel.handler.connect_udp(peer, &purpose).unwrap();
    live.revoke();
    assert_eq!(
        socket.send(&[]).unwrap_err().kind(),
        io::ErrorKind::ConnectionAborted
    );
    assert!(matches!(
        channel.handler.connect_udp(peer, &purpose),
        Err(host::network::NetworkError::Denied { .. })
    ));
}
