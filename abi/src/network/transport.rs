//! Optional host-owned byte transports. Connection creation only runs inside
//! PluginNetwork's grant-checked closure. No raw descriptor crosses this ABI.
use super::*;
use std::io;

struct Connection {
    peer: Peer,
    id: u32,
    local: Option<SocketAddr>,
}

fn callback(peer: &Peer, method: &str, input: &[u8]) -> io::Result<Vec<u8>> {
    peer.invoke(method, input)
        .map_err(|_| io::Error::other("host transport callback failed"))
}

fn receive(peer: &Peer, method: &str, buffer: &mut [u8]) -> io::Result<usize> {
    let bytes = callback(peer, method, buffer.len().to_string().as_bytes())?;
    let n = bytes.len();
    buffer
        .get_mut(..n)
        .ok_or(io::ErrorKind::InvalidData)?
        .copy_from_slice(&bytes);
    Ok(n)
}

fn transmit(peer: &Peer, method: &str, bytes: &[u8]) -> io::Result<usize> {
    let reply = callback(peer, method, bytes)?;
    let n: usize = serde_json::from_slice(&reply).map_err(|_| io::ErrorKind::InvalidData)?;
    if n > bytes.len() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(n)
}

impl Connection {
    fn open(
        peer: &Peer,
        id: u32,
        address: SocketAddr,
        purpose: &Purpose,
        udp: bool,
    ) -> io::Result<Self> {
        let input =
            serde_json::to_vec(&object!({"id":id,"address":address,"purpose":purpose.as_str()}))?;
        let method = if udp {
            "network.udp_open"
        } else {
            "network.tcp_open"
        };
        let output = callback(peer, method, &input)?;
        let mut connection = Self {
            peer: peer.clone(),
            id,
            local: None,
        };
        if udp {
            connection.local =
                Some(serde_json::from_slice(&output).map_err(|_| io::ErrorKind::InvalidData)?);
        } else if !output.is_empty() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(connection)
    }

    fn read_bytes(&self, buf: &mut [u8]) -> io::Result<usize> {
        receive(&self.peer, &format!("network.recv.{}", self.id), buf)
    }

    fn send_bytes(&self, buf: &[u8]) -> io::Result<usize> {
        transmit(&self.peer, &format!("network.send.{}", self.id), buf)
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        // Host loader owns reclamation even if the close notice cannot be delivered.
        let _ = self.peer.invoke(&format!("network.close.{}", self.id), b"");
    }
}

impl Read for Connection {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.read_bytes(buf)
    }
}
impl Write for Connection {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.send_bytes(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        callback(&self.peer, &format!("network.flush.{}", self.id), b"")?;
        Ok(())
    }
}

struct Datagram {
    connection: Connection,
    local: SocketAddr,
}
impl UdpConnection for Datagram {
    fn local_addr(&self) -> SocketAddr {
        self.local
    }
    fn send(&self, buf: &[u8]) -> io::Result<usize> {
        self.connection.send_bytes(buf)
    }
    fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        self.connection.read_bytes(buf)
    }
}

pub(super) fn tcp(
    broker: &Broker,
    id: u32,
    address: SocketAddr,
    purpose: &Purpose,
) -> host::network::NetworkResult<Box<dyn TcpConnection>> {
    broker.capability.connect_tcp_with(address, purpose, || {
        let loader = broker.peer.as_ref().ok_or(io::ErrorKind::Unsupported)?;
        Ok(Box::new(Connection::open(
            loader, id, address, purpose, false,
        )?))
    })
}
pub(super) fn udp(
    broker: &Broker,
    id: u32,
    address: SocketAddr,
    purpose: &Purpose,
) -> host::network::NetworkResult<Box<dyn UdpConnection>> {
    broker.capability.connect_udp_with(address, purpose, || {
        let loader = broker.peer.as_ref().ok_or(io::ErrorKind::Unsupported)?;
        let connection = Connection::open(loader, id, address, purpose, true)?;
        let local = connection.local.ok_or(io::ErrorKind::InvalidData)?;
        Ok(Box::new(Datagram { connection, local }))
    })
}

#[cfg(any(target_os = "linux", windows))]
pub(super) fn worker(broker: &Broker) -> Result<Vec<u8>> {
    struct Pipe<'a>(&'a Peer);
    impl Read for Pipe<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            receive(self.0, "network.worker.read", buf)
        }
    }
    impl Write for Pipe<'_> {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            transmit(self.0, "network.worker.write", buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            callback(self.0, "network.worker.flush", b"")?;
            Ok(())
        }
    }
    let peer = broker.peer.as_ref().ok_or_else(Error::unsupported)?;
    host::network::streaming::serve_split(
        Pipe(peer),
        Pipe(peer),
        &broker.capability.worker_transport(),
    )
    .map_err(transfer_error)?;
    json(())
}
