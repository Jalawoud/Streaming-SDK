//! The host loader supplies one immutable grant set. Calls cannot supply an
//! identity, add grants, pass a socket descriptor, or control RTSP framing.
mod transport;
use crate::common::*;
#[cfg(any(target_os = "linux", windows))]
use host::network::streaming::{OpenError, StreamingSender, Transport};
use host::network::{
    Network, NetworkError, PollingTcpServer, Purpose, TcpConnection, TcpServer, TcpServiceNetwork,
    UdpConnection,
};
use host::rtsp::{RtspConnection, RtspRequest, RtspResponse, RtspServer};
use serde::Deserialize;
use serde_json::json as object;
use services::{
    Evidence, HostEvidence, MemoryAuditRecorder, NetworkHost, PluginNetwork, PluginNetworkGrants,
    StderrEmergencyLog,
};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::num::NonZeroUsize;
use std::sync::Arc;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    worker: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TcpGrant {
    bind: SocketAddr,
    peers: Vec<IpAddr>,
    #[serde(default)]
    lan: bool,
    clients: Option<Vec<IpAddr>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Listener {
    #[serde(default)]
    lan: bool,
    bind: SocketAddr,
    peers: Vec<IpAddr>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grants {
    plugin: String,
    #[serde(default)]
    tcp: Vec<SocketAddr>,
    #[serde(default)]
    udp: Vec<SocketAddr>,
    #[serde(default)]
    listeners: Vec<TcpGrant>,
    #[serde(default)]
    rtsp: Vec<Listener>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    address: SocketAddr,
    purpose: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    #[serde(default)]
    headers: Vec<(String, String)>,
    #[serde(default)]
    body: Vec<u8>,
}

enum Handle {
    Tcp(Box<dyn TcpConnection>),
    Udp(Box<dyn UdpConnection>),
    Server(Box<dyn TcpServer>),
    Polling(Box<dyn PollingTcpServer>),
    RtspServer(Box<dyn RtspServer>),
    Rtsp(Box<dyn RtspConnection>),
    #[cfg(any(target_os = "linux", windows))]
    Worker(StreamingSender),
}

/// Trusted decision and audit infrastructure only. Each plugin must receive
/// a separate, host-selected identity and grant set at endpoint creation.
#[derive(Clone)]
pub(crate) struct Authority {
    pub host: NetworkHost,
    pub audit: Arc<MemoryAuditRecorder>,
}

struct Broker {
    host: NetworkHost,
    capability: PluginNetwork,
    audit: Option<Arc<MemoryAuditRecorder>>,
    peer: Option<Peer>,
}

enum Mode {
    Host(Box<Broker>),
    #[cfg(any(target_os = "linux", windows))]
    Worker,
}

struct Session {
    mode: Mode,
    next: u32,
    handles: BTreeMap<u32, Handle>,
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let config: Config = parse(config)?;
    let authority = shared::<Authority>();
    if config.worker {
        if peer.is_some() || authority.is_some() {
            return Err(Error::invalid(
                "worker authority comes only from the inherited broker",
            ));
        }
        #[cfg(any(target_os = "linux", windows))]
        {
            return Ok(session(Mode::Worker));
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            return Err(Error::unsupported());
        }
    }
    if let Some(authority) = authority {
        return open_host(
            authority.host.clone(),
            peer,
            Some(authority.audit.clone()),
            None,
        );
    }
    let audit = Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(256).unwrap()));
    let host = NetworkHost::new(audit.clone(), Arc::new(StderrEmergencyLog));
    open_host(host, peer, Some(audit), None)
}

fn session(mode: Mode) -> Box<dyn Endpoint> {
    Box::new(Session {
        mode,
        next: 1,
        handles: BTreeMap::new(),
    })
}

// Consult the host for the live destination interface. Missing or malformed
// information cannot widen a grant. The service enforces subnet membership.
fn netmask(loader: &Peer) -> impl Fn(Ipv4Addr) -> Option<Ipv4Addr> + Send + Sync + 'static {
    let loader = loader.clone();
    move |address| {
        let out = loader
            .invoke("network.netmask", &json(address).ok()?)
            .ok()?;
        parse::<Option<Ipv4Addr>>(&out).ok().flatten()
    }
}

pub(crate) fn augment_rtsp(grants: &mut PluginNetworkGrants, bind: SocketAddr, peer: &Peer) {
    grants.allow_rtsp_lan(bind, netmask(peer));
}

pub(crate) fn open_host(
    host: NetworkHost,
    peer: Option<Peer>,
    audit: Option<Arc<MemoryAuditRecorder>>,
    expected_plugin: Option<&str>,
) -> Result<Box<dyn Endpoint>> {
    let mut grants = PluginNetworkGrants::default();
    let plugin = if let Some(loader) = &peer {
        let policy: Grants = parse(&loader.invoke("network.grants", b"{}")?)?;
        let id = Purpose::new(&policy.plugin).map_err(Error::invalid)?;
        if expected_plugin.is_some_and(|expected| expected != policy.plugin) {
            return Err(Error::invalid(
                "network grants differ from bound plugin identity",
            ));
        }
        if id.as_str() != policy.plugin {
            return Err(Error::invalid(
                "host plugin identity has surrounding whitespace",
            ));
        }
        for address in policy.tcp {
            grants.allow_tcp_connect(address);
        }
        for address in policy.udp {
            grants.allow_udp_connect(address);
        }
        for grant in policy.listeners {
            grants.allow_tcp_listen(grant.bind, grant.peers);
            if grant.lan {
                grants.allow_tcp_lan(grant.bind, netmask(loader), grant.clients.as_deref());
            } else if grant.clients.is_some() {
                return Err(Error::invalid("clients requires LAN admission"));
            }
        }
        for grant in policy.rtsp {
            grants.allow_rtsp(grant.bind, grant.peers);
            if grant.lan {
                augment_rtsp(&mut grants, grant.bind, loader);
            }
        }
        policy.plugin
    } else {
        if expected_plugin.is_some() {
            return Err(Error::invalid("missing host network grants callback"));
        }
        "unprovisioned".to_owned()
    };
    Ok(session(Mode::Host(Box::new(Broker {
        capability: host.plugin_network(plugin, grants),
        host,
        audit,
        peer,
    }))))
}

fn network_failure(error: NetworkError) -> Result<Vec<u8>> {
    match error {
        NetworkError::Denied { reason, audit_id } => {
            json(object!({"status":"denied","reason":reason,"audit_id":audit_id}))
        }
        NetworkError::Io { source, audit_id } => {
            json(object!({"status":"io","kind":format!("{:?}",source.kind()),"audit_id":audit_id}))
        }
    }
}

impl Broker {
    fn audit(&self) -> Result<Vec<u8>> {
        let events = self
            .audit
            .as_ref()
            .ok_or_else(Error::unsupported)?
            .snapshot()
            .map_err(Error::failed)?;
        json(
            events
                .into_iter()
                .map(|event| {
                    let purpose = match &event.evidence {
                        Evidence::Host(HostEvidence::PluginNetwork { purpose, .. }) => {
                            Some(purpose.as_str())
                        }
                        _ => None,
                    };
                    object!({"audit_id":event.id.get(),"plugin":event.origin.plugin,
                     "reason":event.condition.reason.as_str(),"purpose":purpose})
                })
                .collect::<Vec<_>>(),
        )
    }
}

fn rtsp_reply(peer: &Peer, id: u32, request: &RtspRequest) -> Result<RtspResponse> {
    let headers: Vec<_> = request
        .headers
        .iter()
        .map(|h| (h.name(), h.value()))
        .collect();
    let bytes = json(
        object!({"id":id,"method":request.method,"target":request.target,
        "cseq":request.cseq,"headers":headers,"body":request.body}),
    )?;
    let response = peer.invoke_scoped("network.rtsp_reply", &bytes, |method, input| {
        if method != "header" {
            return Err(Error::unsupported());
        }
        let name: String = parse(input)?;
        if !host::rtsp::is_token(&name) {
            return Err(Error::invalid("invalid RTSP header name"));
        }
        json(request.header(&name))
    })?;
    parse_response(&response)
}

fn parse_response(input: &[u8]) -> Result<RtspResponse> {
    let response: Response = parse(input)?;
    let mut reply = RtspResponse::ok();
    for (name, value) in response.headers {
        reply = reply.with_header(&name, &value).map_err(Error::invalid)?;
    }
    reply.with_body(response.body).map_err(Error::invalid)
}

fn serve_next(peer: &Peer, id: u32, stream: &mut dyn RtspConnection) -> Result<Vec<u8>> {
    // The SDK reply closure is infallible. Invalid foreign replies can never
    // write an injected header or turn a local error into a stream refusal.
    let mut degraded = false;
    let result = stream.serve_next(&mut |request| {
        rtsp_reply(peer, id, request).unwrap_or_else(|_| {
            degraded = true;
            RtspResponse::ok()
        })
    });
    match result {
        Err(error) => network_failure(error),
        Ok(false) => json(object!({"status":"eof"})),
        Ok(true) if degraded => json(
            object!({"status":"degraded","reason":"RTSP callback failed or returned invalid data","effect":"Host sent an empty successful response"}),
        ),
        Ok(true) => json(object!({"status":"ok"})),
    }
}

impl Session {
    fn insert(
        &mut self,
        handle: Handle,
        local: Option<SocketAddr>,
        peer: Option<SocketAddr>,
    ) -> Result<Vec<u8>> {
        let id = self.next;
        self.next = id
            .checked_add(1)
            .ok_or_else(|| Error::failed("network handle space exhausted"))?;
        self.handles.insert(id, handle);
        json(object!({"status":"ok","id":id,"local":local,"peer":peer}))
    }

    fn connect(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let Request { address, purpose } = parse(input)?;
        let purpose = Purpose::new(&purpose).map_err(Error::invalid)?;
        match &self.mode {
            Mode::Host(broker) => {
                let network = &broker.capability;
                let result = match method {
                    "connect_tcp_with" => transport::tcp(broker, self.next, address, &purpose)
                        .map(|c| (Handle::Tcp(c), None, Some(address))),
                    "connect_udp_with" => {
                        transport::udp(broker, self.next, address, &purpose).map(|c| {
                            let local = c.local_addr();
                            (Handle::Udp(c), Some(local), Some(address))
                        })
                    }
                    "connect_tcp" => network
                        .connect_tcp(address, &purpose)
                        .map(|c| (Handle::Tcp(c), None, Some(address))),
                    "connect_udp" => network.connect_udp(address, &purpose).map(|c| {
                        let local = c.local_addr();
                        (Handle::Udp(c), Some(local), Some(address))
                    }),
                    "listen_tcp" | "listen_persistent_tcp" => (if method == "listen_tcp" {
                        network.listen_tcp(address, &purpose)
                    } else {
                        network.listen_persistent_tcp(address, &purpose)
                    })
                    .map(|s| {
                        let local = s.local_addr();
                        (Handle::Server(s), Some(local), None)
                    }),
                    "serve_rtsp" => network.serve_rtsp(address, &purpose).map(|s| {
                        let local = s.local_addr();
                        (Handle::RtspServer(s), Some(local), None)
                    }),
                    _ => return Err(Error::unsupported()),
                };
                match result {
                    Ok((handle, local, peer)) => self.insert(handle, local, peer),
                    Err(error) => network_failure(error),
                }
            }
            #[cfg(any(target_os = "linux", windows))]
            Mode::Worker => {
                let transport = match method {
                    "connect_tcp" => Transport::Tcp,
                    "connect_udp" => Transport::Udp,
                    _ => return Err(Error::unsupported()),
                };
                match StreamingSender::connect(transport, address, &purpose) {
                    Ok(sender) => self.insert(Handle::Worker(sender), None, Some(address)),
                    Err(OpenError::Denied { reason, audit_id }) => {
                        json(object!({"status":"denied","reason":reason,"audit_id":audit_id}))
                    }
                    Err(OpenError::NetworkIo { message, audit_id }) => {
                        json(object!({"status":"io","message":message,"audit_id":audit_id}))
                    }
                    Err(OpenError::Unavailable(reason)) => {
                        json(object!({"status":"unavailable","reason":reason}))
                    }
                }
            }
        }
    }
}

// Preserve the machine-readable I/O kind on binary methods too. In
// particular, WouldBlock, an empty UDP datagram and TCP EOF are distinct.
fn transfer_error(error: std::io::Error) -> Error {
    Error::failed(
        object!({"status":"io","kind":format!("{:?}",error.kind()),"os_code":error.raw_os_error()}),
    )
}

impl Endpoint for Session {
    fn share(&self, name: &str) -> Result<Shared> {
        match (&self.mode, name) {
            (Mode::Host(broker), "network") => Ok(Shared::new(Authority {
                host: broker.host.clone(),
                audit: broker.audit.clone().ok_or_else(Error::unsupported)?,
            })),
            _ => Err(Error::unsupported()),
        }
    }

    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "rtsp.is_token" => return json(host::rtsp::is_token(&parse::<String>(input)?)),
            "rtsp.header" => {
                let (name, value): (String, String) = parse(input)?;
                let header = host::rtsp::Header::new(&name, &value).map_err(Error::invalid)?;
                return json((header.name(), header.value()));
            }
            "rtsp.response" => {
                let reply = parse_response(input)?;
                let headers: Vec<_> = reply
                    .headers()
                    .iter()
                    .map(|h| (h.name(), h.value()))
                    .collect();
                return json(object!({"headers":headers,"body":reply.body()}));
            }
            #[cfg(any(target_os = "linux", windows))]
            "worker.serve" => {
                return match &self.mode {
                    Mode::Host(broker) => transport::worker(broker),
                    Mode::Worker => Err(Error::unsupported()),
                };
            }
            #[cfg(not(any(target_os = "linux", windows)))]
            "worker.serve" => return Err(Error::unsupported()),
            "connect_tcp"
            | "connect_udp"
            | "listen_tcp"
            | "serve_rtsp"
            | "connect_tcp_with"
            | "connect_udp_with"
            | "listen_persistent_tcp" => {
                return self.connect(method, input);
            }
            "audit" => {
                return match &self.mode {
                    Mode::Host(broker) => broker.audit(),
                    #[cfg(any(target_os = "linux", windows))]
                    Mode::Worker => Err(Error::unsupported()),
                };
            }
            _ => {}
        }
        let (operation, id) = method.split_once('.').ok_or_else(Error::unsupported)?;
        let id = id.parse::<u32>().map_err(Error::invalid)?;
        let handle = self
            .handles
            .get_mut(&id)
            .ok_or_else(|| Error::invalid("unknown network handle"))?;
        match (operation, handle) {
            ("close", _) => {
                self.handles.remove(&id);
                json(())
            }
            ("send", handle) => {
                let n = match handle {
                    Handle::Tcp(c) => c.write(input).map_err(transfer_error)?,
                    Handle::Udp(c) => c.send(input).map_err(transfer_error)?,
                    #[cfg(any(target_os = "linux", windows))]
                    Handle::Worker(c) => {
                        c.send(input).map_err(transfer_error)?;
                        input.len()
                    }
                    _ => return Err(Error::unsupported()),
                };
                json(n)
            }
            ("upgrade_tcp", Handle::Tcp(c)) => {
                let peer = match &self.mode {
                    Mode::Host(broker) => broker.peer.as_ref().ok_or_else(Error::unsupported)?,
                    #[cfg(any(target_os = "linux", windows))]
                    Mode::Worker => return Err(Error::unsupported()),
                };
                let approved: bool = parse(&peer.invoke("network.authorize_upgrade", &json(id)?)?)?;
                if !approved {
                    return Err(Error::failed("host declined TCP protocol upgrade"));
                }
                PluginNetwork::upgrade_tcp(c.as_mut()).map_err(transfer_error)?;
                json(())
            }
            ("flush", connection) => {
                match connection {
                    Handle::Tcp(c) => c.flush(),
                    #[cfg(any(target_os = "linux", windows))]
                    Handle::Worker(c) => c.flush(),
                    _ => return Err(Error::unsupported()),
                }
                .map_err(transfer_error)?;
                json(())
            }
            ("recv" | "try_recv", handle) => {
                let limit: usize = parse(input)?;
                // StreamingSender preserves zero-capacity TCP reads as
                // no-ops and checks the entire UDP datagram at the broker.
                // A host transport could silently truncate with this size.
                let minimum = match handle {
                    #[cfg(any(target_os = "linux", windows))]
                    Handle::Worker(_) => 0,
                    _ => 1,
                };
                if !(minimum..=65535).contains(&limit) {
                    return Err(Error::invalid(format!(
                        "read size must be {minimum}..65535"
                    )));
                }
                let mut bytes = vec![0; limit];
                let n = match handle {
                    Handle::Tcp(c) if operation == "recv" => {
                        c.read(&mut bytes).map_err(transfer_error)?
                    }
                    Handle::Udp(c) if operation == "recv" => {
                        c.recv(&mut bytes).map_err(transfer_error)?
                    }
                    #[cfg(any(target_os = "linux", windows))]
                    Handle::Worker(c) if operation == "try_recv" => {
                        c.try_recv(&mut bytes).map_err(transfer_error)?
                    }
                    #[cfg(any(target_os = "linux", windows))]
                    Handle::Worker(c) => c.recv(&mut bytes).map_err(transfer_error)?,
                    _ => return Err(Error::unsupported()),
                };
                bytes.truncate(n);
                Ok(bytes)
            }
            ("into_polling", Handle::Server(_)) => {
                let Some(Handle::Server(server)) = self.handles.remove(&id) else {
                    unreachable!()
                };
                self.handles.insert(
                    id,
                    Handle::Polling(server.into_polling().map_err(transfer_error)?),
                );
                json(())
            }
            ("accept" | "try_accept", server) => {
                let result = match (operation, server) {
                    ("accept", Handle::Server(s)) => {
                        s.accept().map(|(peer, c)| Some((peer, Handle::Tcp(c))))
                    }
                    ("try_accept", Handle::Polling(s)) => s
                        .try_accept()
                        .map(|r| r.map(|(peer, c)| (peer, Handle::Tcp(c)))),
                    ("try_accept", Handle::RtspServer(s)) => s
                        .try_accept()
                        .map(|r| r.map(|c| (c.peer_addr(), Handle::Rtsp(c)))),
                    _ => return Err(Error::unsupported()),
                };
                match result {
                    Ok(Some((peer, c))) => self.insert(c, None, Some(peer)),
                    Ok(None) => json(object!({"status":"idle"})),
                    Err(error) => network_failure(error),
                }
            }
            ("serve_next", Handle::Rtsp(stream)) => match &self.mode {
                Mode::Host(broker) => serve_next(
                    broker.peer.as_ref().ok_or_else(Error::unsupported)?,
                    id,
                    &mut **stream,
                ),
                #[cfg(any(target_os = "linux", windows))]
                Mode::Worker => Err(Error::unsupported()),
            },
            _ => Err(Error::unsupported()),
        }
    }
}

#[cfg(test)]
mod tests;
