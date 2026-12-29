//! Connected UDP and TCP for isolated workers. The host owns each socket.
//! Transfers use the same authorized handle in both directions.
use super::{Network, NetworkError, Purpose, TcpConnection, UdpConnection};
use crate::interfaces::worker::{CallId, with_call};
use crate::state::worker::PrivateChannel;
use crate::worker_frame::{receive, send};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const CONTROL_LIMIT: usize = 2048;
/// Maximum byte count in one authorized send or receive request. Other
/// connected adapters use the same bound without exposing a socket.
pub const MAX_CHUNK: usize = 65535;
const MAX_SENDERS: usize = 64;
enum Channel {
    New,
    Connected(PrivateChannel),
    Closed,
}
static CHANNEL: Mutex<Channel> = Mutex::new(Channel::New);

pub const STREAMING_ENV: &str = "STREAMING_STREAMING_CHANNEL";
/// Advertised by hosts that can receive on the existing streaming channel.
/// Do not send new frame types to an older, send-only broker.
pub const RECEIVE_ENV: &str = "STREAMING_STREAMING_RECEIVE";
#[cfg(windows)]
pub const STREAMING_READ_ENV: &str = "STREAMING_STREAMING_READ";
#[cfg(windows)]
pub const STREAMING_WRITE_ENV: &str = "STREAMING_STREAMING_WRITE";

#[cfg(target_os = "linux")]
const INVALID_SENDER: i32 = rustix::io::Errno::BADF.raw_os_error();
#[cfg(target_os = "linux")]
const SEND_FAILED: i32 = rustix::io::Errno::IO.raw_os_error();
#[cfg(windows)]
const INVALID_SENDER: i32 = windows_sys::Win32::Foundation::ERROR_INVALID_HANDLE as i32;
#[cfg(windows)]
const SEND_FAILED: i32 = windows_sys::Win32::Foundation::ERROR_WRITE_FAULT as i32;

/// The broker understands scoped opens. Only the host can resolve a request
/// against a live exchange on this particular worker's private channel.
pub const SCOPED_NETWORK_ENV: &str = "STREAMING_SCOPED_NETWORK";

#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum Transport {
    Udp,
    Tcp,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Request {
    Open {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call: Option<CallId>,
        transport: Transport,
        peer: SocketAddr,
        purpose: String,
    },
    Close {
        id: u64,
    },
}

impl Request {
    fn open(transport: Transport, peer: SocketAddr, purpose: &Purpose, scoped: bool) -> Self {
        Self::Open {
            call: if scoped { CallId::current() } else { None },
            transport,
            peer,
            purpose: purpose.as_str().into(),
        }
    }
}

// Only setup uses JSON. Packet data stays binary.
const CONTROL: u8 = 1;
const PACKET: u8 = 2;
const RECEIVE: u8 = 3;
// Receive replies start with a signed length. Negative values are socket
// errors (-1 - index), distinct from transport failure, TCP EOF and zero-length
// datagrams. This is wire order. Append only.
const READ_ERRORS: &[io::ErrorKind] = &[
    io::ErrorKind::Other,
    io::ErrorKind::WouldBlock,
    io::ErrorKind::TimedOut,
    io::ErrorKind::ConnectionAborted,
    io::ErrorKind::ConnectionReset,
    io::ErrorKind::NotConnected,
    io::ErrorKind::InvalidData,
    io::ErrorKind::Interrupted,
    io::ErrorKind::ConnectionRefused,
    io::ErrorKind::PermissionDenied,
];

#[derive(Debug, Serialize, Deserialize)]
pub enum OpenError {
    Denied { reason: String, audit_id: u64 },
    NetworkIo { message: String, audit_id: u64 },
    Unavailable(String),
}
impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Denied { reason, audit_id } => write!(f, "{reason} (audit {audit_id})"),
            Self::NetworkIo { message, audit_id } => write!(f, "{message} (audit {audit_id})"),
            Self::Unavailable(message) => f.write_str(message),
        }
    }
}
impl std::error::Error for OpenError {}
impl From<NetworkError> for OpenError {
    fn from(error: NetworkError) -> Self {
        match error {
            NetworkError::Denied { reason, audit_id } => Self::Denied {
                reason: reason.into(),
                audit_id,
            },
            NetworkError::Io { source, audit_id } => Self::NetworkIo {
                message: source.to_string(),
                audit_id,
            },
        }
    }
}

fn exchange<T>(call: impl FnOnce(&mut PrivateChannel) -> io::Result<T>) -> io::Result<T> {
    let mut channel = CHANNEL
        .lock()
        .map_err(|_| io::Error::other("worker network lock poisoned"))?;
    if matches!(*channel, Channel::New) {
        *channel = Channel::Connected(crate::worker_channels::take(b'N', STREAMING_ENV)?);
    }
    let Channel::Connected(stream) = &mut *channel else {
        return Err(io::ErrorKind::BrokenPipe.into());
    };
    let result = call(stream);
    if result.is_err() {
        // Never resume a partial frame or reopen the inherited Windows pipe ends.
        *channel = Channel::Closed;
    }
    result
}

pub struct StreamingSender {
    id: u64,
    transport: Transport,
    can_receive: bool,
}

impl StreamingSender {
    pub fn connect(
        transport: Transport,
        peer: SocketAddr,
        purpose: &Purpose,
    ) -> Result<Self, OpenError> {
        // Older brokers reject unknown fields, including on scoped providers.
        let scoped = std::env::var_os(SCOPED_NETWORK_ENV).as_deref() == Some("1".as_ref());
        let id = exchange(|stream| {
            stream.write_all(&[CONTROL])?;
            send(
                stream,
                &Request::open(transport, peer, purpose, scoped),
                CONTROL_LIMIT,
            )?;
            receive::<Result<u64, OpenError>>(stream, CONTROL_LIMIT)?
                .ok_or(io::ErrorKind::UnexpectedEof.into())
        })
        .map_err(|e| OpenError::Unavailable(e.to_string()))??;
        Ok(Self {
            id,
            transport,
            can_receive: std::env::var_os(RECEIVE_ENV).as_deref() == Some("1".as_ref()),
        })
    }

    /// Read from the approved peer. TCP returns up to one chunk, with zero
    /// indicating EOF for a nonempty buffer. UDP consumes one datagram, even
    /// when empty. A datagram too large for the buffer is discarded and
    /// reported as InvalidData. Older send-only hosts return Unsupported.
    pub fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut delay = Duration::from_millis(1);
        loop {
            match self.try_recv(buf) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    // Don't hold the worker-wide IPC lock while the peer is
                    // idle. Another sender may need to trigger this reply.
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    std::thread::sleep(delay.min(remaining));
                    delay = (delay * 2).min(Duration::from_millis(10));
                }
                result => return result,
            }
        }
    }

    /// Make one broker request. An idle peer returns WouldBlock.
    pub fn try_recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() && matches!(self.transport, Transport::Tcp) {
            return Ok(0);
        }
        if !self.can_receive {
            return Err(io::ErrorKind::Unsupported.into());
        }
        exchange(|stream| {
            let mut header = [0; 11];
            header[0] = RECEIVE;
            header[1..9].copy_from_slice(&self.id.to_be_bytes());
            header[9..].copy_from_slice(&(buf.len().min(MAX_CHUNK) as u16).to_be_bytes());
            stream.write_all(&header)?;
            read_reply(stream, buf)
        })?
    }

    /// Returns after the host socket accepted the bytes. An empty UDP datagram is valid.
    pub fn send(&self, bytes: &[u8]) -> io::Result<()> {
        if matches!(self.transport, Transport::Udp) && bytes.len() > MAX_CHUNK {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "UDP datagram exceeds 65535 bytes",
            ));
        }
        exchange(|stream| {
            // Keep a single TCP write ordered across IPC chunks. Empty writes
            // also go through so a zero-length UDP datagram reaches its peer.
            let mut remaining = bytes;
            loop {
                let (chunk, rest) = remaining.split_at(remaining.len().min(MAX_CHUNK));
                let mut header = [0; 11];
                header[0] = PACKET;
                header[1..9].copy_from_slice(&self.id.to_be_bytes());
                header[9..].copy_from_slice(&(chunk.len() as u16).to_be_bytes());
                stream.write_all(&header)?;
                stream.write_all(chunk)?;
                let mut code = [0; 4];
                stream.read_exact(&mut code)?;
                let errno = i32::from_be_bytes(code);
                if errno != 0 {
                    return Ok(Err(io::Error::from_raw_os_error(errno)));
                }
                if rest.is_empty() {
                    return Ok(Ok(()));
                }
                remaining = rest;
            }
        })?
    }
}

// Keep datagrams explicit: an empty UDP reply is not end-of-stream.
impl Read for StreamingSender {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.transport {
            Transport::Tcp => self.recv(buf),
            Transport::Udp => Err(io::ErrorKind::Unsupported.into()),
        }
    }
}

impl Write for StreamingSender {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if matches!(self.transport, Transport::Udp) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let n = buf.len().min(MAX_CHUNK);
        self.send(&buf[..n])?;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        // Every write already waits for the host socket acknowledgement.
        Ok(())
    }
}

// Only a broken/malformed frame poisons the shared channel. A socket error is
// local to one sender, so the outer result remains successful.
fn read_reply(mut stream: impl Read, buf: &mut [u8]) -> io::Result<io::Result<usize>> {
    let mut header = [0; 4];
    stream.read_exact(&mut header)?;
    let size = i32::from_be_bytes(header);
    if size < 0 {
        let kind = READ_ERRORS
            .get((-1 - size) as usize)
            .ok_or(io::ErrorKind::InvalidData)?;
        return Ok(Err((*kind).into()));
    }
    let n = size as usize;
    if n > buf.len().min(MAX_CHUNK) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    stream.read_exact(&mut buf[..n])?;
    Ok(Ok(n))
}

impl Drop for StreamingSender {
    fn drop(&mut self) {
        if let Err(e) = exchange(|stream| {
            stream.write_all(&[CONTROL])?;
            send(stream, &Request::Close { id: self.id }, CONTROL_LIMIT)
        }) && !matches!(
            e.kind(),
            io::ErrorKind::BrokenPipe
                | io::ErrorKind::NotConnected
                | io::ErrorKind::ConnectionReset
        ) {
            // Closing the private channel also releases all of its host sockets.
            crate::lifecycle::CleanupFailure::new(format!(
                "Closing the sender channel failed ({})",
                e.kind()
            ))
            .warn(
                &crate::logging::worker::logger(),
                "Could not confirm streaming sender release",
                "The host releases remaining sockets when this worker disconnects.",
            );
        }
    }
}

enum Socket {
    Udp(Box<dyn UdpConnection>),
    Tcp(Box<dyn TcpConnection>),
}

fn receive_packet(
    socket: Option<&mut Socket>,
    data: &mut [u8],
    limit: usize,
    mut replies: impl Write,
) -> io::Result<()> {
    let result = match socket {
        Some(Socket::Tcp(tcp)) => tcp.read(&mut data[..limit]),
        // Receive the entire datagram on both platforms so that a short
        // worker buffer cannot silently truncate a message.
        Some(Socket::Udp(udp)) => udp.recv(data),
        None => Err(io::ErrorKind::NotConnected.into()),
    };
    let status = match result {
        Ok(n) if n <= limit => n as i32,
        other => {
            let kind = other.err().map_or(io::ErrorKind::InvalidData, |e| e.kind());
            let index = READ_ERRORS.iter().position(|&k| k == kind).unwrap_or(0);
            -1 - index as i32
        }
    };
    replies.write_all(&status.to_be_bytes())?;
    if status > 0 {
        replies.write_all(&data[..status as usize])?;
    }
    replies.flush()
}

fn open_sender(
    network: &dyn Network,
    sockets: &mut BTreeMap<u64, Socket>,
    next_id: &mut u64,
    transport: Transport,
    peer: SocketAddr,
    purpose: &str,
) -> Result<u64, OpenError> {
    let purpose = Purpose::new(purpose).map_err(|e| OpenError::Unavailable(e.to_string()))?;
    if sockets.len() >= MAX_SENDERS {
        return Err(OpenError::Unavailable(
            "too many open streaming senders".into(),
        ));
    }
    let id = next_id
        .checked_add(1)
        .ok_or_else(|| OpenError::Unavailable("sender IDs exhausted".into()))?;
    let socket = match transport {
        Transport::Udp => Socket::Udp(network.connect_udp(peer, &purpose)?),
        Transport::Tcp => Socket::Tcp(network.connect_tcp(peer, &purpose)?),
    };
    sockets.insert(id, socket);
    *next_id = id;
    Ok(id)
}

/// Host side of a private, worker-bound channel. Never transfer Internet socket
/// descriptors into a sandbox, since a native worker could redirect one.
/// For scoped senders, resolve `CallId::current()` at connect time and bind
/// the returned socket to that live call for the duration of its use.
#[cfg(target_os = "linux")]
pub fn serve(stream: std::os::unix::net::UnixStream, network: &dyn Network) -> io::Result<()> {
    serve_split(&stream, &stream, network)
}

/// Serve the same worker protocol over distinct request and reply pipes.
/// The host must associate both with the same worker and authorization chain.
/// Socket reads must return WouldBlock when idle so other handles can progress.
pub fn serve_split(
    mut requests: impl Read,
    mut replies: impl Write,
    network: &dyn Network,
) -> io::Result<()> {
    let mut sockets = BTreeMap::new();
    let mut next_id = 0u64;
    let mut data = vec![0; MAX_CHUNK];
    let mut kind = [0];
    while requests.read(&mut kind)? != 0 {
        match kind[0] {
            CONTROL => {
                match receive(&mut requests, CONTROL_LIMIT)?.ok_or(io::ErrorKind::UnexpectedEof)? {
                    Request::Open {
                        call,
                        transport,
                        peer,
                        purpose,
                    } => {
                        let result = with_call(call, || {
                            open_sender(
                                network,
                                &mut sockets,
                                &mut next_id,
                                transport,
                                peer,
                                &purpose,
                            )
                        });
                        send(&mut replies, &result, CONTROL_LIMIT)?;
                    }
                    Request::Close { id } => {
                        sockets.remove(&id);
                    }
                }
            }
            PACKET | RECEIVE => {
                let mut id = [0; 8];
                let mut size = [0; 2];
                requests.read_exact(&mut id)?;
                requests.read_exact(&mut size)?;
                let id = u64::from_be_bytes(id);
                let size = usize::from(u16::from_be_bytes(size));
                if kind[0] == RECEIVE {
                    receive_packet(sockets.get_mut(&id), &mut data, size, &mut replies)?;
                    continue;
                }
                let bytes = &mut data[..size];
                requests.read_exact(bytes)?;
                let status = match sockets.get_mut(&id) {
                    Some(Socket::Udp(socket)) => socket.send(bytes).map(|_| ()),
                    Some(Socket::Tcp(socket)) => socket.write_all(bytes),
                    None => Err(io::Error::from_raw_os_error(INVALID_SENDER)),
                };
                if status.is_err() && matches!(sockets.get(&id), Some(Socket::Tcp(_))) {
                    // write_all may have partially sent a chunk.
                    sockets.remove(&id);
                }
                let errno = status
                    .err()
                    .map_or(0, |e| e.raw_os_error().unwrap_or(SEND_FAILED));
                replies.write_all(&errno.to_be_bytes())?;
                replies.flush()?;
            }
            _ => return Err(io::ErrorKind::InvalidData.into()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{network::NetworkResult, rtsp::RtspServer};

    struct Broker(CallId);

    #[test]
    fn datagrams_keep_boundaries_and_short_buffers_consume_one_reply() -> io::Result<()> {
        struct Datagrams(Mutex<std::collections::VecDeque<Vec<u8>>>);
        impl UdpConnection for Datagrams {
            fn local_addr(&self) -> SocketAddr {
                unreachable!()
            }
            fn send(&self, _: &[u8]) -> io::Result<usize> {
                unreachable!()
            }
            fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
                let packet = self
                    .0
                    .lock()
                    .unwrap()
                    .pop_front()
                    .ok_or(io::ErrorKind::WouldBlock)?;
                buf[..packet.len()].copy_from_slice(&packet);
                Ok(packet.len())
            }
        }
        let packets = [vec![], vec![1; 4], vec![2; 3]];
        let mut socket = Socket::Udp(Box::new(Datagrams(Mutex::new(packets.into()))));
        let mut data = [0; 8];
        let mut reply = Vec::new();
        for limit in [0, 3, 3, 3] {
            receive_packet(Some(&mut socket), &mut data, limit, &mut reply)?;
        }
        let mut wire = &reply[..];
        let mut buf = [0; 3];
        assert_eq!(read_reply(&mut wire, &mut [])??, 0);
        assert_eq!(
            read_reply(&mut wire, &mut buf)?.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(read_reply(&mut wire, &mut buf)??, 3);
        assert_eq!(buf, [2; 3]);
        assert_eq!(
            read_reply(&mut wire, &mut buf)?.unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert!(wire.is_empty());
        Ok(())
    }

    #[test]
    fn legacy_hosts_and_bad_frames_do_not_look_like_eof() {
        let sender = std::mem::ManuallyDrop::new(StreamingSender {
            id: 1,
            transport: Transport::Tcp,
            can_receive: false,
        });
        assert_eq!(
            sender.recv(&mut [0]).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        for size in [2i32, i32::MIN] {
            assert_eq!(
                read_reply(&size.to_be_bytes()[..], &mut [0])
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
        }
        assert_eq!(
            read_reply(&1i32.to_be_bytes()[..], &mut [0])
                .unwrap_err()
                .kind(),
            io::ErrorKind::UnexpectedEof
        );
    }

    impl Network for Broker {
        fn connect_udp(&self, _: SocketAddr, _: &Purpose) -> NetworkResult<Box<dyn UdpConnection>> {
            assert!(CallId::current().is_none());
            Err(NetworkError::Denied {
                reason: "AUTHORIZATION_DENIED",
                audit_id: 41,
            })
        }

        fn connect_tcp(&self, _: SocketAddr, _: &Purpose) -> NetworkResult<Box<dyn TcpConnection>> {
            assert!(CallId::current() == Some(self.0));
            Ok(Box::new(io::Cursor::new(b"abc".to_vec())))
        }

        fn serve_rtsp(&self, _: SocketAddr, _: &Purpose) -> NetworkResult<Box<dyn RtspServer>> {
            unreachable!()
        }
    }

    #[test]
    fn scoped_open_rebinds_only_the_current_request_after_an_ordinary_denial() -> io::Result<()> {
        let (requests, mut worker) = io::pipe()?;
        let (mut reader, replies) = io::pipe()?;
        let peer = "127.0.0.1:3210".parse().unwrap();
        let purpose = Purpose::new("Send video").unwrap();
        let call = CallId::new([1; 16]);
        let plain = call.run(|| Request::open(Transport::Udp, peer, &purpose, false));
        assert_eq!(
            serde_json::to_string(&plain)?,
            r#"{"Open":{"transport":"Udp","peer":"127.0.0.1:3210","purpose":"Send video"}}"#
        );
        let scoped = call.run(|| Request::open(Transport::Tcp, peer, &purpose, true));
        let host = std::thread::spawn(move || {
            let outer = CallId::new([2; 16]);
            outer.run(|| {
                let result = serve_split(requests, replies, &Broker(call));
                assert!(CallId::current() == Some(outer));
                result
            })
        });
        for request in [
            plain,
            scoped,
            Request::open(Transport::Udp, peer, &purpose, true),
        ] {
            worker.write_all(&[CONTROL])?;
            send(&mut worker, &request, CONTROL_LIMIT)?;
        }
        for denied in [true, false, true] {
            let reply = receive::<Result<u64, OpenError>>(&mut reader, CONTROL_LIMIT)?.unwrap();
            if denied {
                assert!(
                    matches!(reply, Err(OpenError::Denied { reason, audit_id: 41 }) if reason == "AUTHORIZATION_DENIED")
                );
            } else {
                assert_eq!(reply.unwrap(), 1);
            }
        }
        let mut buf = [0; 2];
        for (id, expected) in [
            (2u64, None),
            (1, Some(&b"ab"[..])),
            (1, Some(&b"c"[..])),
            (1, Some(&b""[..])),
        ] {
            worker.write_all(&[RECEIVE])?;
            worker.write_all(&id.to_be_bytes())?;
            worker.write_all(&2u16.to_be_bytes())?;
            let result = read_reply(&mut reader, &mut buf)?;
            if let Some(bytes) = expected {
                assert_eq!(&buf[..result?], bytes);
            } else {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::NotConnected);
            }
        }
        // Invalid handles fail locally. A maximum-size write on the original
        // sender still completes, including over a smaller Windows pipe.
        for (id, status) in [(2u64, INVALID_SENDER), (1, 0)] {
            worker.write_all(&[PACKET])?;
            worker.write_all(&id.to_be_bytes())?;
            worker.write_all(&u16::MAX.to_be_bytes())?;
            worker.write_all(&vec![3; MAX_CHUNK])?;
            let mut ack = [0; 4];
            reader.read_exact(&mut ack)?;
            assert_eq!(i32::from_be_bytes(ack), status);
        }
        drop(worker);
        host.join().unwrap()
    }
}
