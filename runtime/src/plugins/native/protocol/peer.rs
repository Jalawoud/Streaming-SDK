//! One operator-approved connected stream, never a socket or address API.
//! Only trusted application code can install a resolver or introduce a peer.
use super::*;
use std::{
    io::{ErrorKind, Read, Write},
    net::{SocketAddr, TcpStream},
    sync::{Mutex, OnceLock, Weak},
    time::{Duration, Instant},
};
#[cfg(not(target_os = "macos"))]
pub(crate) use streaming_sandbox::peers::MAX_CONNECTED_CHUNK;
#[cfg(not(target_os = "macos"))]
use streaming_sandbox::peers::PeerGrant;
#[cfg(target_os = "macos")]
pub(crate) const MAX_CONNECTED_CHUNK: usize = u16::MAX as usize;

// The Apple dispatcher has no ambient network service. Its sole operation
// is a connected TCP stream to the literal operator endpoint. Validate both
// the reviewed address and the socket returned by an embedding resolver.
#[cfg(target_os = "macos")]
fn check_endpoint(endpoint: SocketAddr) -> Result<()> {
    if endpoint.port() == 0
        || endpoint.ip().is_unspecified()
        || endpoint.ip().is_multicast()
        || endpoint.ip().to_canonical() != endpoint.ip()
        || matches!(endpoint, SocketAddr::V6(v6) if v6.flowinfo() != 0)
    {
        return Err("expected exact unicast TCP destination".into());
    }
    Ok(())
}

#[path = "review.rs"]
pub(crate) mod review;
#[cfg(all(test, any(target_os = "linux", target_env = "gnu")))]
#[path = "peer_tests.rs"]
mod tests;

const MAX_BYTES_PER_SECOND: usize = 128 << 20;
const MAX_OPERATIONS_PER_SECOND: usize = 10_000;

type Resolver = dyn Fn(&ProtocolRequest) -> Result<Option<ProtocolPeer>> + Send + Sync;
static RESOLVER: OnceLock<Box<Resolver>> = OnceLock::new();

/// Install the trusted application's reviewer once before dispatching any
/// commands. Default is no connection. Never resolve a discovery candidate
/// as a trusted peer without an independent pairing and user decision.
pub fn install_protocol_peer_resolver(
    resolver: impl Fn(&ProtocolRequest) -> Result<Option<ProtocolPeer>> + Send + Sync + 'static,
) -> Result<()> {
    RESOLVER
        .set(Box::new(resolver))
        .map_err(|_| "protocol peer resolver already installed".into())
}

/// Identity and action chosen by the trusted application. Verify the selected
/// binding, exact image and operation against the user's current approval.
/// address is a lookup hint, not authority. Native mode is explicitly trusted
/// and does not have an isolated image digest.
pub struct ProtocolRequest {
    pub id: String,
    pub contract: String,
    pub release: Option<String>,
    pub image_sha256: Option<[u8; 32]>,
    pub operation: String,
    pub address: Option<String>,
    pub activation: u64,
    token: Arc<()>,
}

struct Connection {
    stream: TcpStream,
    since: Instant,
    operations: usize,
    bytes: usize,
}

type Handle = Mutex<Option<Connection>>;

/// Revocation is immediate for subsequent operations and queued requests.
/// Keeping this handle cannot prolong the underlying session or socket.
#[derive(Clone)]
pub struct ProtocolRevocation(Weak<Handle>);
impl ProtocolRevocation {
    pub fn revoke(&self) {
        if let Some(connection) = self.0.upgrade()
            && let Ok(mut active) = connection.lock()
        {
            *active = None;
        }
    }
}

/// Single-use result of a positive application decision. Cannot be moved to
/// another operation, image or session by returning a previous approval.
pub struct ProtocolPeer {
    connection: Arc<Handle>,
    activation: u64,
    token: Arc<()>,
}

impl ProtocolRequest {
    /// Supply a separately approved endpoint and an already-connected stream
    /// to that exact endpoint. The application retains pairing and protocol
    /// trust decisions. A fresh socket is needed for each accepted request.
    pub fn approve(
        &self,
        endpoint: SocketAddr,
        stream: TcpStream,
    ) -> Result<(ProtocolPeer, ProtocolRevocation)> {
        if self.activation != authority::generation() {
            return Err("stale protocol approval".into());
        }
        #[cfg(not(target_os = "macos"))]
        PeerGrant::connected_tcp("protocol".into(), endpoint, &stream)?;
        #[cfg(target_os = "macos")]
        {
            check_endpoint(endpoint)?;
            if stream.peer_addr()? != endpoint {
                return Err("connected socket does not match the approved peer".into());
            }
        }
        stream.set_nonblocking(true)?;
        let connection = Arc::new(Mutex::new(Some(Connection {
            stream,
            since: Instant::now(),
            operations: 0,
            bytes: 0,
        })));
        let revoke = ProtocolRevocation(Arc::downgrade(&connection));
        Ok((
            ProtocolPeer {
                connection,
                activation: self.activation,
                token: Arc::clone(&self.token),
            },
            revoke,
        ))
    }
}

pub(super) fn resolve(
    module: &abi::Module,
    operation: &str,
    request: &[u8],
) -> Result<Option<ProtocolPeer>> {
    if let Some(approval) = review::current() {
        return resolve_with(module, operation, request, &move |req| approval.decide(req))?
            .map(Some)
            .ok_or_else(|| "required connected role unavailable".into());
    }
    let Some(resolver) = RESOLVER.get() else {
        return Ok(None);
    };
    resolve_with(module, operation, request, resolver.as_ref())
}

fn resolve_with(
    module: &abi::Module,
    operation: &str,
    bytes: &[u8],
    resolver: &Resolver,
) -> Result<Option<ProtocolPeer>> {
    let protocol = &module.extensions.protocol;
    let eligible = match module.slot {
        Slot::Host => protocol.call_connected.is_some() && module.allows(operation),
        Slot::Session => protocol.negotiate_connected.is_some() && operation == "negotiate",
        _ => false,
    };
    if !eligible || !module.allows("open") {
        return Ok(None);
    }
    let activation = authority::generation();
    if !external::current_activation(module) {
        return Err("inactive protocol provider".into());
    }
    let args: serde_json::Value = serde_json::from_slice(bytes)?;
    let request = ProtocolRequest {
        id: module.id.clone(),
        contract: module.contract.clone(),
        release: module.binding_version().map(str::to_owned),
        image_sha256: external::image_digest(module),
        operation: operation.to_owned(),
        address: args
            .get("address")
            .or_else(|| args.get(0))
            .and_then(|value| value.as_str())
            .map(str::to_owned),
        activation,
        token: Arc::new(()),
    };
    let decision = resolver(&request)?;
    if decision.as_ref().is_some_and(|peer| {
        !Arc::ptr_eq(&peer.token, &request.token)
            || peer.activation != authority::generation()
            || !external::current_activation(module)
    }) {
        return Err("protocol approval belongs to another request".into());
    }
    Ok(decision)
}

#[repr(C)]
pub(super) struct Table {
    version: u32,
    size: u32,
    context: *const ProtocolPeer,
    read: unsafe extern "C" fn(*const ProtocolPeer, *mut u8, usize) -> i32,
    write: unsafe extern "C" fn(*const ProtocolPeer, *const u8, usize) -> i32,
}

impl ProtocolPeer {
    pub(super) fn table(&self) -> Table {
        Table {
            version: 1,
            size: size_of::<Table>() as u32,
            context: self,
            read,
            write,
        }
    }

    fn transfer(&self, operation: impl FnOnce(&mut TcpStream) -> std::io::Result<usize>) -> i32 {
        let Ok(mut handle) = self.connection.lock() else {
            return -1;
        };
        let Some(state) = handle.as_mut() else {
            return -1;
        };
        if self.activation != authority::generation() {
            *handle = None;
            return -1;
        }
        if state.since.elapsed() >= Duration::from_secs(1) {
            state.since = Instant::now();
            state.bytes = 0;
            state.operations = 0;
        }
        if state.operations >= MAX_OPERATIONS_PER_SECOND
            || state.bytes > MAX_BYTES_PER_SECOND - MAX_CONNECTED_CHUNK
        {
            return -2;
        }
        state.operations += 1;
        match operation(&mut state.stream) {
            Ok(n) if self.activation == authority::generation() => {
                state.bytes += n;
                n as i32
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => -2,
            _ => {
                *handle = None;
                -1
            }
        }
    }
}

unsafe extern "C" fn read(peer: *const ProtocolPeer, out: *mut u8, size: usize) -> i32 {
    if peer.is_null() || out.is_null() || !(1..=MAX_CONNECTED_CHUNK).contains(&size) {
        return -1;
    }
    // SAFETY: the broker or trusted native provider supplies a writable
    // buffer. This scope retains the peer and output until the read returns.
    unsafe { &*peer }
        .transfer(|stream| stream.read(unsafe { std::slice::from_raw_parts_mut(out, size) }))
}

unsafe extern "C" fn write(peer: *const ProtocolPeer, data: *const u8, size: usize) -> i32 {
    if peer.is_null() || data.is_null() || !(1..=MAX_CONNECTED_CHUNK).contains(&size) {
        return -1;
    }
    // SAFETY: the broker or trusted native provider lends these bytes for
    // the call. The connection is never exposed to the provider.
    unsafe { &*peer }
        .transfer(|stream| stream.write(unsafe { std::slice::from_raw_parts(data, size) }))
}
