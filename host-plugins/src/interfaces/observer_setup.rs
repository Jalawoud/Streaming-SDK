//! A capture observer may publish its settings synchronously before its
//! descriptor. The host can spend longer committing that schema to SQLite
//! than the entire worker handshake. Measure that single transaction here,
//! outside the descriptor parser and all subsequent frame exchanges.
use super::{CAPTURE_OBSERVER_SETUP_LIMIT, TimedIo, TimedStream};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::{io, os::fd::AsFd, sync::mpsc::Receiver, time::Instant};

pub(super) fn before_descriptor(
    stream: &mut TimedStream,
    declaration: Receiver<Instant>,
) -> io::Result<()> {
    let reader = match &stream.io {
        TimedIo::Socket(socket) => socket.as_fd(),
        TimedIo::Pipes(reader, _) => reader.as_fd(),
    };
    // Readiness only. Do not consume or replay any part of the descriptor.
    let ready = loop {
        let remaining = stream.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break false;
        }
        let timeout = Timespec::try_from(remaining).map_err(io::Error::other)?;
        match poll(&mut [PollFd::new(&reader, PollFlags::IN)], Some(&timeout)) {
            Ok(n) => break n != 0,
            Err(rustix::io::Errno::INTR) => continue,
            Err(error) => return Err(error.into()),
        }
    };
    stream.deadline = adjusted(stream.deadline, ready, declaration);
    stream.remaining().map(drop)
}

fn adjusted(deadline: Instant, ready: bool, declaration: Receiver<Instant>) -> Instant {
    let Ok(start) = declaration.try_recv() else {
        return deadline;
    };
    if start >= deadline {
        return deadline;
    }
    // Only a host transaction already in progress at expiry can hold the
    // wait open. A worker that proceeds without its reply cannot force a wait.
    let end = if ready {
        declaration.try_recv().ok()
    } else {
        let limit = deadline + CAPTURE_OBSERVER_SETUP_LIMIT;
        declaration
            .recv_timeout(limit.saturating_duration_since(Instant::now()))
            .ok()
    };
    match end {
        Some(end) => {
            deadline
                + end
                    .saturating_duration_since(start)
                    .min(CAPTURE_OBSERVER_SETUP_LIMIT)
        }
        None => deadline,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        os::unix::net::UnixStream,
        sync::mpsc,
        time::Duration,
    };

    #[test]
    fn only_one_completed_host_write_is_credited_within_the_total_limit() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        for (first, last, due) in [
            (25, 25, 250),
            (100, 125, 275),
            (249, 574, 575),
            (250, 575, 250),
            (280, 580, 250),
            (50, 2300, 2250),
        ] {
            for ready in [false, true] {
                let (tx, rx) = mpsc::channel();
                for time in [first, last, last + 1, last + 500] {
                    tx.send(at(time)).unwrap();
                }
                assert_eq!(adjusted(at(250), ready, rx), at(due));
            }
        }
    }

    #[test]
    fn no_registration_or_failed_declaration_leaves_the_deadline_unchanged() {
        let now = Instant::now();
        let deadline = now + Duration::from_millis(250);
        let (tx, rx) = mpsc::channel();
        assert_eq!(adjusted(deadline, false, rx), deadline);
        drop(tx);
        let (tx, rx) = mpsc::channel();
        tx.send(now).unwrap();
        drop(tx);
        assert_eq!(adjusted(deadline, false, rx), deadline);
    }

    #[test]
    fn a_partial_descriptor_gets_no_credit_for_a_concurrent_pending_write() {
        let (reader, mut writer) = UnixStream::pair().unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut stream = TimedStream::new(reader, deadline).unwrap();
        let (tx, rx) = mpsc::channel();
        tx.send(Instant::now()).unwrap();
        writer.write_all(b"x").unwrap();
        before_descriptor(&mut stream, rx).unwrap();
        assert_eq!(stream.deadline, deadline);
        let mut byte = [0];
        stream.read_exact(&mut byte).unwrap();
        assert_eq!(byte, *b"x");
    }
}
