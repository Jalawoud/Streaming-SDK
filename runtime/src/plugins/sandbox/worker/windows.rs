//! The same private, overlapped pipe used by the media provider protocol.
//! The byte count and deadline for each record always come from the viewer.
use super::Result;
use crate::plugins::windows_pipe::Endpoint;
use std::time::Instant;
use streaming_sandbox::{Local, Sandbox, WorkerProcess};

pub(super) type Socket = Option<Endpoint>;

pub(super) fn spawn(sandbox: Sandbox<'_>) -> Result<(Socket, WorkerProcess<Local>)> {
    let (endpoint, process) = Endpoint::spawn(sandbox)?;
    Ok((Some(endpoint), process))
}

pub(super) fn send(socket: &mut Socket, prefix: &[u8], data: &[u8], until: Instant) -> Result<()> {
    let pipe = socket.as_mut().ok_or("filter worker retired")?;
    for mut part in [prefix, data] {
        while !part.is_empty() {
            let n = pipe.write(part, until)?;
            if n == 0 {
                return Err("filter worker disconnected".into());
            }
            part = &part[n..];
        }
    }
    Ok(())
}

pub(super) fn receive(socket: &mut Socket, mut bytes: &mut [u8], until: Instant) -> Result<()> {
    let pipe = socket.as_mut().ok_or("filter worker retired")?;
    while !bytes.is_empty() {
        let n = pipe.read(bytes, until)?;
        if n == 0 {
            return Err("incomplete filter reply".into());
        }
        bytes = &mut bytes[n..];
    }
    Ok(())
}
