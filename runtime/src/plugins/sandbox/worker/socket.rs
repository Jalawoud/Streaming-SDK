//! Fixed-frame transport for Unix stream workers.
use super::Result;
use std::{
    io::{IoSlice, Read, Write},
    os::unix::net::UnixStream,
    time::{Duration, Instant},
};
// Absolute deadline even if a worker dribbles bytes to reset a socket timeout.
fn remaining(until: Instant) -> Result<Duration> {
    until
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
        .ok_or_else(|| "plugin timeout".into())
}

fn transfer(error: std::io::Error) -> std::io::Error {
    match error.kind() {
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
            std::io::Error::new(std::io::ErrorKind::TimedOut, "plugin timeout")
        }
        _ => error,
    }
}

// Send the fixed prefix and large payload together without copying pixels.
// Partial writes can stop on either side of the record boundary.
pub(super) fn send(
    socket: &mut UnixStream,
    prefix: &[u8],
    data: &[u8],
    until: Instant,
) -> Result<()> {
    let mut parts = [IoSlice::new(prefix), IoSlice::new(data)];
    let mut rest = &mut parts[..];
    while !rest.is_empty() {
        socket.set_write_timeout(Some(remaining(until)?))?;
        let n = socket.write_vectored(rest).map_err(transfer)?;
        if n == 0 {
            return Err("native plugin worker disconnected".into());
        }
        IoSlice::advance_slices(&mut rest, n);
    }
    Ok(())
}

pub(super) fn receive(socket: &mut UnixStream, mut bytes: &mut [u8], until: Instant) -> Result<()> {
    while !bytes.is_empty() {
        socket.set_read_timeout(Some(remaining(until)?))?;
        let n = socket.read(bytes).map_err(transfer)?;
        if n == 0 {
            return Err("native plugin worker disconnected".into());
        }
        bytes = &mut bytes[n..];
    }
    Ok(())
}
