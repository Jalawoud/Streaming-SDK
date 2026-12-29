//! Opt-in packed SDR pixel processing on a dedicated, supervised pipe.
//! The application retains every device, native surface and frame property.
//! This protocol carries neither row padding nor addresses. Use the signed
//! host-plugin wrapper for worker supervision and a nonblocking submit path.
use crate::{
    encoder::{ColorRange, ColorSpace, CpuFrame, CpuPlane, PixelFormat},
    outcome::{Completion, Decision},
    worker_frame,
};
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};

pub const OPERATION: &str = "process";
const PROTOCOL: &str = "streaming.cpu-processor/1";
const MAX_HEADER: usize = 4096;
const MAX_BYTES: usize = 32 << 20;

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

/// Fixed per source and PLAY. v1 is tightly packed, full-range sRGB BGRA8.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Format {
    pub width: u32,
    pub height: u32,
}

impl Format {
    pub fn byte_count(self) -> io::Result<usize> {
        if !(1..=8192).contains(&self.width) || !(1..=8192).contains(&self.height) {
            return Err(invalid());
        }
        let len = self.width as usize * 4 * self.height as usize;
        (len <= MAX_BYTES).then_some(len).ok_or_else(invalid)
    }

    pub fn accepts(self, frame: &CpuFrame) -> bool {
        self.byte_count().is_ok()
            && (frame.width, frame.height) == (self.width, self.height)
            && frame.format == PixelFormat::Bgra8
            && frame.color.is_none_or(|c| {
                c.space == ColorSpace::Srgb && c.range == ColorRange::Full && c.hdr.is_none()
            })
            && frame.validate().is_ok()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Open {
    protocol: String,
    format: Format,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    lease: u64,
    sequence: u64,
    timestamp_ns: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    lease: u64,
    outcome: Completion<bool>,
}

fn receive<T: serde::de::DeserializeOwned>(read: &mut impl Read) -> io::Result<T> {
    worker_frame::receive(read, MAX_HEADER)
        .map_err(|error| io::Error::from(error.kind()))?
        .ok_or_else(|| io::ErrorKind::UnexpectedEof.into())
}

/// Worker implementation. Change only the supplied packed pixels. A false
/// return requires a failure decision and sends no output image.
pub trait Processor {
    fn process(
        &mut self,
        sequence: u64,
        timestamp_ns: u64,
        pixels: &mut [u8],
        decision: &mut Decision,
    ) -> bool;
}

/// Serve a private stdio channel. The worker has no application-selected
/// path, desktop, peer, handle, clipboard or network operations.
pub fn serve<P: Processor>(open: impl FnOnce(Format) -> io::Result<P>) -> io::Result<()> {
    serve_on(io::stdin().lock(), io::stdout().lock(), open)
}

fn serve_on<P: Processor>(
    mut read: impl Read,
    mut write: impl Write,
    open: impl FnOnce(Format) -> io::Result<P>,
) -> io::Result<()> {
    let hello: Open = receive(&mut read)?;
    if hello.protocol != PROTOCOL {
        return Err(invalid());
    }
    let mut pixels = vec![0; hello.format.byte_count()?];
    let mut processor = open(hello.format)?;
    worker_frame::send(&mut write, &hello, MAX_HEADER)?;
    let mut previous = 0u64;
    while let Some(header) = worker_frame::receive::<Header>(&mut read, MAX_HEADER)? {
        if previous.checked_add(1) != Some(header.lease) {
            return Err(invalid());
        }
        previous = header.lease;
        read.read_exact(&mut pixels)?;
        let outcome = Completion::run(|decision| {
            processor.process(header.sequence, header.timestamp_ns, &mut pixels, decision)
        });
        outcome
            .decision
            .check_result(outcome.result)
            .map_err(|_| invalid())?;
        let success = outcome.result;
        worker_frame::send(
            &mut write,
            &Reply {
                lease: header.lease,
                outcome,
            },
            MAX_HEADER,
        )?;
        if success {
            write.write_all(&pixels)?;
            write.flush()?;
        }
    }
    Ok(())
}

/// One persistent transaction stream. The supervisor owns the absolute
/// deadline and must retire the process on any I/O or protocol error.
pub struct Channel<R, W> {
    read: R,
    write: W,
    format: Format,
    lease: Option<u64>,
}

impl<R: Read, W: Write> Channel<R, W> {
    pub fn open(mut read: R, mut write: W, format: Format) -> io::Result<Self> {
        format.byte_count()?;
        let hello = Open {
            protocol: PROTOCOL.into(),
            format,
        };
        worker_frame::send(&mut write, &hello, MAX_HEADER)?;
        let reply: Open = receive(&mut read)?;
        if reply.protocol != PROTOCOL || reply.format != format {
            return Err(invalid());
        }
        Ok(Self {
            read,
            write,
            format,
            lease: Some(0),
        })
    }

    /// Only the host supplies timing, format and dimensions. Opaque
    /// backing bytes and padding outside active rows never cross the pipe.
    pub fn process(&mut self, frame: &CpuFrame) -> io::Result<Completion<Option<CpuFrame>>> {
        if !self.format.accepts(frame) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let lease = self
            .lease
            .take()
            .and_then(|n| n.checked_add(1))
            .ok_or_else(invalid)?;
        let header = Header {
            lease,
            sequence: frame.sequence,
            timestamp_ns: frame.timestamp_ns,
        };
        worker_frame::send(&mut self.write, &header, MAX_HEADER)?;
        let stride = self.format.width as usize * 4;
        let plane = frame.plane_bytes(0).ok_or_else(invalid)?;
        if frame.planes[0].stride == stride {
            self.write.write_all(plane)?;
        } else {
            for row in plane.chunks(frame.planes[0].stride) {
                self.write.write_all(&row[..stride])?;
            }
        }
        self.write.flush()?;
        let reply: Reply = receive(&mut self.read)?;
        if reply.lease != lease {
            return Err(invalid());
        }
        let Completion { result, decision } = reply.outcome;
        decision.check_result(result).map_err(|_| invalid())?;
        let result = if result {
            let mut bytes = vec![0; self.format.byte_count()?];
            self.read.read_exact(&mut bytes)?;
            Some(CpuFrame {
                width: frame.width,
                height: frame.height,
                format: frame.format,
                color: frame.color,
                sequence: frame.sequence,
                timestamp_ns: frame.timestamp_ns,
                bytes,
                planes: vec![CpuPlane { offset: 0, stride }],
            })
        } else {
            None
        };
        self.lease = Some(lease);
        Ok(Completion { result, decision })
    }
}

#[cfg(test)]
mod tests;
