//! A private pipe for one host-selected media source and one PLAY.
//!
//! Send bounded, typed metadata and the exact payload. No offsets into
//! host memory, capture tokens, native handles or plugin-selected addresses.
//! Run the blocking exchange only on a supervised background thread.
use crate::{
    encoder::{CpuFrame, PixelFormat},
    session::StreamInfo,
    worker_frame,
};
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};

const PROTOCOL: &[u8] = b"streaming.media-copy.v1\n";
const MAX_HEADER: usize = 2048;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    RawVideo,
    CodedVideo,
    Opus,
}

impl Source {
    /// A streaming.worker v1 grant. No source implies any other source.
    pub const fn operation(self) -> &'static str {
        match self {
            Self::RawVideo => "media.raw_video",
            Self::CodedVideo => "media.coded_video",
            Self::Opus => "media.opus",
        }
    }

    pub const fn limit(self) -> usize {
        match self {
            Self::RawVideo => 16 << 20,
            Self::CodedVideo => 4 << 20,
            Self::Opus => 64 << 10,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Layout {
    Cpu {
        width: u32,
        height: u32,
        format: PixelFormat,
    },
    Video {
        keyframe: bool,
        after_invalidation: bool,
    },
    Opus,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sample {
    pub sequence: u64,
    pub timestamp_ns: u64,
    pub layout: Layout,
}

#[derive(Clone, Copy, Default)]
pub struct PackedPlane {
    pub offset: usize,
    pub stride: usize,
    pub rows: usize,
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

impl Sample {
    /// Reconstruct active rows using the same layout rules as CpuFrame.
    /// Never expose allocator slack or padding between source rows.
    pub fn planes(&self) -> io::Result<([PackedPlane; 3], usize)> {
        let Layout::Cpu {
            width,
            height,
            format,
        } = self.layout
        else {
            return Err(invalid());
        };
        if !(1..=16_384).contains(&width) || !(1..=16_384).contains(&height) {
            return Err(invalid());
        }
        let mut planes = [PackedPlane::default(); 3];
        let mut len = 0usize;
        for (index, &(x, y, bytes)) in format.planes().iter().enumerate() {
            let stride = (width as usize)
                .div_ceil(x)
                .checked_mul(bytes)
                .ok_or_else(invalid)?;
            let rows = (height as usize).div_ceil(y);
            let plane = planes.get_mut(index).ok_or_else(invalid)?;
            *plane = PackedPlane {
                offset: len,
                stride,
                rows,
            };
            len = len
                .checked_add(rows.checked_mul(stride).ok_or_else(invalid)?)
                .ok_or_else(invalid)?;
            if len > Source::RawVideo.limit() {
                return Err(invalid());
            }
        }
        Ok((planes, len))
    }

    /// Fill a preallocated host buffer, performing one copy per active byte.
    /// Validate every plane before the first write.
    pub fn copy_cpu(frame: &CpuFrame, out: &mut Vec<u8>) -> io::Result<Self> {
        Self::sample_cpu(frame, out, 1)
    }

    /// Copy the top-left element of each divisor-by-divisor block within
    /// each plane independently. Preserve complete pixels and chroma pairs.
    /// Divisor one retains the ordinary raw frame budget. Reduced copies
    /// have a separate work bound, even with a full-size preallocated slot.
    pub fn sample_cpu(frame: &CpuFrame, out: &mut Vec<u8>, divisor: u8) -> io::Result<Self> {
        if !matches!(divisor, 1 | 2 | 4 | 8 | 16 | 32)
            || !(1..=16_384).contains(&frame.width)
            || !(1..=16_384).contains(&frame.height)
        {
            return Err(invalid());
        }
        let width = frame.width.div_ceil(u32::from(divisor));
        let height = frame.height.div_ceil(u32::from(divisor));
        if divisor != 1 && width.checked_mul(height).is_none_or(|area| area > 262_144) {
            return Err(invalid());
        }
        let sample = Self {
            sequence: frame.sequence,
            timestamp_ns: frame.timestamp_ns,
            layout: Layout::Cpu {
                width,
                height,
                format: frame.format,
            },
        };
        let (packed, len) = sample.planes()?;
        // Check each extent with plane_bytes below. Avoid constructing an
        // allocated encoder error for malformed input on the provider path.
        if len > out.capacity() || frame.planes.len() != frame.format.planes().len() {
            return Err(invalid());
        }
        for (i, plane) in frame.planes.iter().enumerate() {
            let end = plane
                .offset
                .checked_add(frame.plane_bytes(i).ok_or_else(invalid)?.len())
                .ok_or_else(invalid)?;
            if frame
                .planes
                .iter()
                .enumerate()
                .any(|(j, p)| i != j && (plane.offset..end).contains(&p.offset))
            {
                return Err(invalid());
            }
        }
        out.clear();
        let step = usize::from(divisor);
        for ((src, dst), &(_, _, unit)) in
            frame.planes.iter().zip(packed).zip(frame.format.planes())
        {
            for row in 0..dst.rows {
                // ceil(ceil(n / step) / sub) == ceil(ceil(n / sub) / step).
                // Each selected unit lies inside the validated active row.
                let start = src
                    .offset
                    .checked_add(
                        row.checked_mul(step)
                            .and_then(|r| r.checked_mul(src.stride))
                            .ok_or_else(invalid)?,
                    )
                    .ok_or_else(invalid)?;
                if step == 1 {
                    let end = start.checked_add(dst.stride).ok_or_else(invalid)?;
                    out.extend_from_slice(frame.bytes.get(start..end).ok_or_else(invalid)?);
                } else {
                    for offset in (0..dst.stride).step_by(unit) {
                        let at = start
                            .checked_add(offset.checked_mul(step).ok_or_else(invalid)?)
                            .ok_or_else(invalid)?;
                        let end = at.checked_add(unit).ok_or_else(invalid)?;
                        let bytes = frame.bytes.get(at..end).ok_or_else(invalid)?;
                        out.extend_from_slice(bytes);
                    }
                }
            }
        }
        debug_assert_eq!(out.len(), len);
        Ok(sample)
    }

    fn check(&self, source: Source, size: usize) -> io::Result<()> {
        if size == 0 || size > source.limit() {
            return Err(invalid());
        }
        match (source, self.layout) {
            (Source::RawVideo, Layout::Cpu { .. }) if self.planes()?.1 == size => Ok(()),
            (Source::CodedVideo, Layout::Video { .. }) | (Source::Opus, Layout::Opus) => Ok(()),
            _ => Err(invalid()),
        }
    }
}

/// The sole return channel carries a bounded disposition for this sample.
/// No worker-selected text, arbitrary payload or audit ID enters host logs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Receipt {
    Fulfilled = 1,
    Fallback = 2,
    Degraded = 3,
    Failed = 4,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Open {
    version: u8,
    source: Source,
    stream: StreamInfo,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    sample: Sample,
    size: usize,
}

/// Host-side exchange with a single outstanding receipt. Discard the pipes
/// after any error. Supervision must interrupt blocked writes and reads.
pub struct Channel<R, W> {
    source: Source,
    read: R,
    write: W,
}

impl<R: Read, W: Write> Channel<R, W> {
    pub fn open(mut read: R, mut write: W, source: Source, stream: StreamInfo) -> io::Result<Self> {
        if source == Source::Opus && !stream.audio {
            return Err(invalid());
        }
        worker_frame::send(
            &mut write,
            &Open {
                version: 1,
                source,
                stream,
            },
            MAX_HEADER,
        )?;
        let mut answer = [0; PROTOCOL.len()];
        read.read_exact(&mut answer)?;
        if answer != PROTOCOL {
            return Err(invalid());
        }
        Ok(Self {
            source,
            read,
            write,
        })
    }

    pub fn deliver(&mut self, sample: Sample, bytes: &[u8]) -> io::Result<Receipt> {
        sample.check(self.source, bytes.len())?;
        worker_frame::send(
            &mut self.write,
            &Header {
                sample,
                size: bytes.len(),
            },
            MAX_HEADER,
        )?;
        self.write.write_all(bytes)?;
        self.write.flush()?;
        let mut ack = [0; 9];
        self.read.read_exact(&mut ack)?;
        if ack[..8] != sample.sequence.to_le_bytes() {
            return Err(invalid());
        }
        match ack[8] {
            1 => Ok(Receipt::Fulfilled),
            2 => Ok(Receipt::Fallback),
            3 => Ok(Receipt::Degraded),
            4 => Ok(Receipt::Failed),
            _ => Err(invalid()),
        }
    }
}

/// Worker endpoint. The caller supplies exactly the source its startup
/// snapshot approved. Every payload is validated before dispatch.
pub fn serve(
    source: Source,
    mut input: impl Read,
    mut output: impl Write,
    mut observe: impl FnMut(&StreamInfo, Sample, &[u8]) -> Receipt,
) -> io::Result<()> {
    let open: Open = worker_frame::receive(&mut input, MAX_HEADER)?.ok_or_else(invalid)?;
    if open.version != 1 || open.source != source || (source == Source::Opus && !open.stream.audio)
    {
        return Err(invalid());
    }
    output.write_all(PROTOCOL)?;
    output.flush()?;
    let mut data = Vec::new();
    while let Some(Header { sample, size }) = worker_frame::receive(&mut input, MAX_HEADER)? {
        sample.check(source, size)?;
        data.resize(size, 0);
        input.read_exact(&mut data)?;
        let receipt = observe(&open.stream, sample, &data);
        let mut ack = [0; 9];
        ack[..8].copy_from_slice(&sample.sequence.to_le_bytes());
        ack[8] = receipt as u8;
        output.write_all(&ack)?;
        output.flush()?;
        if receipt == Receipt::Failed {
            break;
        }
    }
    Ok(())
}
