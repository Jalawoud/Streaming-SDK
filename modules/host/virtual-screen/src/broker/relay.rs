//! The parent authenticates to the broker outside the worker's user namespace.
//! A worker can request the next frame, never select a card or a connector.
use super::*;
use crate::VirtualScreenCapture;
use rustix::net::{accept_with, bind, listen};
use std::os::unix::net::UnixStream;
use streaming_host_sdk::stream::CaptureProvider;

pub struct SeatRelay {
    stop: OwnedFd,
}

impl Drop for SeatRelay {
    fn drop(&mut self) {
        let _ = shutdown(&self.stop, Shutdown::Both);
    }
}

impl SeatRelay {
    /// Bind in a fresh, parent-private directory. Mount only this socket in
    /// the worker. Each reopen creates a new authenticated broker session.
    pub fn bind(
        path: &Path,
        source: VirtualScreenSource,
        lease: UnixStream,
        logger: Logger,
    ) -> io::Result<Self> {
        let card = source.card.ok_or_else(wire::invalid)?;
        if pool::seat_number(card)?.is_none() || source.connector == 0 {
            return Err(denied("private capture requires a dedicated seat card"));
        }
        let listener = socket_with(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            None,
        )?;
        bind(&listener, &SocketAddrUnix::new(path)?)?;
        listen(&listener, 1)?;
        let (stop, life) = socketpair(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC,
            None,
        )?;
        std::thread::Builder::new()
            .name("seat-capture".into())
            .spawn(move || {
                let run = || -> io::Result<()> {
                    while active(listener.as_fd(), life.as_fd(), lease.as_fd())? {
                        let client = accept_with(&listener, SocketFlags::CLOEXEC)?;
                        if socket_peercred(&client)?.uid != geteuid() {
                            return Err(denied("unexpected private capture client"));
                        }
                        if let Err(e) =
                            serve(client.as_fd(), life.as_fd(), lease.as_fd(), source, &logger)
                            && !peer_closed(&e)
                        {
                            let _ = logger.log_warning(
                                "Private capture interrupted",
                                "The assigned Virtual Screen or worker channel is unavailable",
                                "This capture closes. Reopen stays on the same seat.",
                            );
                        }
                    }
                    Ok(())
                };
                if run().is_err() {
                    let _ = logger.log_warning(
                        "Private capture relay stopped",
                        "The private listener or its client failed validation",
                        "Only this seat loses frame delivery.",
                    );
                }
            })?;
        Ok(Self { stop })
    }
}

// Device and connector numbers are reusable. A lost allocation channel
// invalidates this relay even if the same numbers appear again.
fn active(client: BorrowedFd<'_>, life: BorrowedFd<'_>, lease: BorrowedFd<'_>) -> io::Result<bool> {
    let mut fds = [
        PollFd::new(&client, PollFlags::IN),
        PollFd::new(&life, PollFlags::IN),
        PollFd::new(&lease, PollFlags::IN),
    ];
    poll(&mut fds, None)?;
    Ok(fds[1].revents().is_empty() && fds[2].revents().is_empty())
}

fn serve(
    client: BorrowedFd<'_>,
    life: BorrowedFd<'_>,
    lease: BorrowedFd<'_>,
    source: VirtualScreenSource,
    logger: &Logger,
) -> io::Result<()> {
    set_socket_timeout(client, Timeout::Send, Some(FRAME_TIMEOUT))?;
    let broker = BrokerCapture::open_wire(source, Version::PrivateSeat, logger)?
        .ok_or_else(|| denied("the capture service lacks private seat support"))?;
    forward(
        client,
        life,
        lease,
        VirtualScreenCapture::from_broker(broker, logger.clone()),
    )
}

fn forward(
    client: BorrowedFd<'_>,
    life: BorrowedFd<'_>,
    lease: BorrowedFd<'_>,
    mut provider: VirtualScreenCapture,
) -> io::Result<()> {
    wire::command(client, wire::OPENED)?;
    while active(client, life, lease)? {
        if wire::recv(client)?.command(None)? != [wire::CAPTURE] {
            return Err(wire::invalid());
        }
        let mut decision = Decision::default();
        match provider.capture(&mut decision) {
            Ok(Some(frame)) => wire::frame(client, &frame, Version::VerifiedGrants, &decision)?,
            Ok(None) => wire::command(client, wire::EMPTY)?,
            Err(error) => {
                wire::send_snapshot_failure(client, Version::VerifiedGrants, &decision)?;
                return Err(io::Error::other(error));
            }
        }
    }
    Ok(())
}

impl VirtualScreenCapture {
    /// The worker sees only the read-only bind mount from its supervisor.
    pub fn open_seat(logger: Logger) -> io::Result<Self> {
        let socket = socket_with(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC,
            None,
        )?;
        connect(&socket, &SocketAddrUnix::new("/tmp/seat-capture.sock")?)?;
        set_socket_timeout(&socket, Timeout::Recv, Some(OPEN_TIMEOUT))?;
        set_socket_timeout(&socket, Timeout::Send, Some(FRAME_TIMEOUT))?;
        if wire::recv(socket.as_fd())?.command(None)? != [wire::OPENED] {
            return Err(wire::invalid());
        }
        set_socket_timeout(&socket, Timeout::Recv, Some(FRAME_TIMEOUT * 2))?;
        Ok(Self::from_broker(
            BrokerCapture::from_negotiated(socket, Version::VerifiedGrants, None, &logger),
            logger,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (OwnedFd, OwnedFd) {
        socketpair(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC,
            None,
        )
        .unwrap()
    }

    #[test]
    fn expired_assignment_wins_over_pending_request() {
        let (client, server) = pair();
        let (_guard, life) = pair();
        let (owner, lease) = pair();
        wire::command(client.as_fd(), wire::CAPTURE).unwrap();
        drop(owner);
        assert!(!active(server.as_fd(), life.as_fd(), lease.as_fd()).unwrap());
        assert!(!Version::PREFERRED.contains(&Version::PrivateSeat));
    }

    #[test]
    fn relay_preserves_idle_then_frame_and_refuses_retargeting() {
        let (client, server) = pair();
        let (sender, broker) = pair();
        let (_guard, life) = pair();
        let (_owner, lease) = pair();
        let logger = Logger::new(|_| Ok(()));
        let make = |fd| {
            VirtualScreenCapture::from_broker(
                BrokerCapture::from_negotiated(fd, Version::PrivateSeat, None, &logger),
                logger.clone(),
            )
        };
        let capture = make(broker);
        let task = std::thread::spawn(move || {
            forward(server.as_fd(), life.as_fd(), lease.as_fd(), capture)
        });
        assert_eq!(
            wire::recv(client.as_fd()).unwrap().command(None).unwrap(),
            [wire::OPENED]
        );
        let switch = client.try_clone().unwrap();
        let mut consumer = make(client);
        wire::command(sender.as_fd(), wire::EMPTY).unwrap();
        let mut decision = Decision::default();
        assert!(consumer.capture(&mut decision).unwrap().is_none());
        assert_eq!(decision, Decision::fulfilled());
        let mut frame = super::super::tests::test_frame(87);
        frame.planes[0].acquire_fence = Some(std::fs::File::open("/dev/null").unwrap().into());
        wire::frame(
            sender.as_fd(),
            &frame,
            Version::PrivateSeat,
            &Decision::fulfilled(),
        )
        .unwrap();
        let copy = consumer.capture(&mut decision).unwrap().unwrap();
        assert_eq!(
            (copy.sequence, copy.timestamp_ns, copy.color),
            (87, 42, frame.color)
        );
        assert!(copy.planes[0].acquire_fence.is_some());
        assert_eq!(decision, Decision::fulfilled());
        wire::open(
            switch.as_fd(),
            VirtualScreenSource {
                card: Some(2),
                connector: 8,
            },
            Version::VerifiedGrants,
        )
        .unwrap();
        assert_eq!(
            task.join().unwrap().unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }
}
