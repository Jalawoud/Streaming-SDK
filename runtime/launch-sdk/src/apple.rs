//! Private control-only IPC for an exact, distributor-embedded macOS helper.
//! No sandbox-exec profiles, dynamically loaded libraries or runtime signing.
use super::{Result, Worker};
#[path = "private_apple.rs"]
mod private_apple;
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    process::Child,
    time::{Duration, Instant},
};

const LIMIT: usize = 65536;

/// Process lifetime is the lifetime of one launch policy invocation.
pub struct Channel {
    child: Child,
    socket: UnixStream,
    sequence: u32,
    failed: bool,
}

impl Channel {
    /// Use a newly created private directory and a compile-time pinned image.
    /// The caller retains ownership of the temporary directory.
    pub fn start(owner: &str, image: &[u8], directory: &Path) -> Result<Self> {
        if !streaming_client_sdk::launch::identifier(owner)
            || !owner.starts_with("core.")
            || image.is_empty()
            || image.len() > 64 * 1024 * 1024
        {
            return Err("invalid launch helper binding".into());
        }
        let (socket, child) =
            private_apple::start(&format!("local.streaming.launch.{owner}"), image, directory)?;
        let mut channel = Self {
            child,
            socket,
            sequence: 0,
            failed: false,
        };
        if channel.exchange(1, owner.as_bytes(), 8)? != b"STCORE03" {
            return Err("invalid sandbox launch handshake".into());
        }
        Ok(channel)
    }

    fn exchange(&mut self, op: u8, input: &[u8], max: usize) -> Result<Vec<u8>> {
        if self.failed || input.len() > LIMIT || max > LIMIT {
            return Err("invalid launch request".into());
        }
        self.failed = true;
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or("launch sequence exhausted")?;
        let mut request = Vec::with_capacity(18 + input.len());
        for n in [self.sequence, 1, input.len() as u32, max as u32] {
            request.extend(n.to_le_bytes());
        }
        request.extend([op, 2]);
        request.extend(input);
        let end = Instant::now()
            + Duration::from_millis(match op {
                1 => 4000,
                3 => 100,
                _ => 500,
            });
        let remaining = || {
            end.checked_duration_since(Instant::now())
                .ok_or("launch worker timed out")
        };
        let mut bytes = &request[..];
        while !bytes.is_empty() {
            self.socket.set_write_timeout(Some(remaining()?))?;
            let n = self.socket.write(bytes)?;
            if n == 0 {
                return Err("launch worker stopped".into());
            }
            bytes = &bytes[n..];
        }
        let mut receive = |mut dst: &mut [u8]| -> Result<()> {
            while !dst.is_empty() {
                self.socket.set_read_timeout(Some(remaining()?))?;
                let n = self.socket.read(dst)?;
                if n == 0 {
                    return Err("launch worker disconnected".into());
                }
                dst = &mut dst[n..];
            }
            Ok(())
        };
        let mut header = [0; 8];
        receive(&mut header)?;
        let size = u32::from_le_bytes(header[4..].try_into().unwrap()) as usize;
        if header[..4] != self.sequence.to_le_bytes() || size > max {
            return Err("bad launch worker reply".into());
        }
        let mut result = vec![0; size];
        receive(&mut result)?;
        self.failed = false;
        Ok(result)
    }
}

impl Worker for Channel {
    fn request(&mut self, input: &[u8], max: usize) -> Result<Vec<u8>> {
        let reply = self.exchange(2, input, max);
        if reply.is_err() {
            self.failed = true;
            let _ = self.child.kill();
        }
        reply
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        if !self.failed {
            let _ = self.exchange(3, &[], 0);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
