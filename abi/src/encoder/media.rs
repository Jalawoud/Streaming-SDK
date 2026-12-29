//! Metadata is one JSON line, followed by opaque bytes, never a JSON byte array.
use super::*;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
use host::stream::dmabuf::{DmaBufFrame, DmaBufPlane, FrameColor, GammaLut};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

fn split(input: &[u8]) -> Result<(&[u8], &[u8])> {
    let n = input
        .iter()
        .take(8193)
        .position(|&byte| byte == b'\n')
        .ok_or_else(|| Error::invalid("Expected an encoder metadata line up to 8192 bytes"))?;
    Ok((&input[..n], &input[n + 1..]))
}

fn packet(header: impl Serialize, body: &[u8]) -> Result<Vec<u8>> {
    let mut bytes = json(header)?;
    bytes.reserve(1 + body.len());
    bytes.push(b'\n');
    bytes.extend_from_slice(body);
    Ok(bytes)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Picture {
    Native(native::Picture),
    Cpu {
        width: u32,
        height: u32,
        sequence: u64,
        timestamp_ns: u64,
        format: PixelFormat,
        color: Option<ColorInfo>,
        planes: Vec<CpuPlane>,
    },
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    DmaBuf {
        width: u32,
        height: u32,
        sequence: u64,
        timestamp_ns: u64,
        fourcc: u32,
        modifier: u64,
        color: DrmColor,
        planes: Vec<Plane>,
    },
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plane {
    fd: i32,
    acquire_fence: Option<i32>,
    pitch: u32,
    offset: u32,
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[derive(Serialize, Deserialize)]
enum DrmColor {
    Unknown,
    Srgb,
    Bt2020Pq([u8; 32]),
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub(crate) fn duplicate(fd: i32) -> Result<OwnedFd> {
    // SAFETY: fcntl checks even an invalid integer descriptor. The returned
    // duplicate is uniquely owned and does not consume the caller's fd.
    let copy = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) };
    if copy < 0 {
        return Err(Error::invalid(
            "Cannot duplicate a DMA-BUF or fence descriptor",
        ));
    }
    // SAFETY: F_DUPFD_CLOEXEC created a fresh descriptor above.
    Ok(unsafe { OwnedFd::from_raw_fd(copy) })
}

pub(crate) fn decode_frame(input: &[u8]) -> Result<EncoderFrame> {
    decode_frame_with(input, resource)
}

/// Worker callers supply a capability lookup closed over pre-resolved owners.
/// Never consult thread-local registrations from a background thread.
pub(crate) fn decode_frame_with(
    input: &[u8],
    lookup: impl FnMut(&str, &str) -> Result<Resource>,
) -> Result<EncoderFrame> {
    let (header, bytes) = split(input)?;
    decode(parse(header)?, bytes, lookup)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WithRegions {
    frame: Picture,
    regions: Vec<Region>,
}

pub(super) fn decode_submission(input: &[u8]) -> Result<(EncoderFrame, Vec<Region>)> {
    let (header, bytes) = split(input)?;
    let (picture, regions) = match parse::<Picture>(header) {
        Ok(picture) => (picture, Vec::new()),
        Err(_) => {
            let WithRegions { frame, regions } = parse(header)?;
            if regions.len() > 16 {
                return Err(Error::invalid("At most 16 encoder regions are allowed"));
            }
            (frame, regions)
        }
    };
    let frame = decode(picture, bytes, resource)?;
    let (width, height) = frame.dimensions();
    if regions.iter().any(|r| !r.fits(width, height)) {
        return Err(Error::invalid(
            "Invalid encoder region shape or quantizer delta",
        ));
    }
    Ok((frame, regions))
}

fn decode(
    picture: Picture,
    bytes: &[u8],
    lookup: impl FnMut(&str, &str) -> Result<Resource>,
) -> Result<EncoderFrame> {
    let frame = match picture {
        Picture::Native(metadata) => {
            if !bytes.is_empty() {
                return Err(Error::invalid("Native frames cannot carry inline pixels"));
            }
            metadata.resolve(lookup)?
        }
        Picture::Cpu {
            width,
            height,
            sequence,
            timestamp_ns,
            format,
            color,
            planes,
        } => EncoderFrame::Cpu(CpuFrame {
            width,
            height,
            sequence,
            timestamp_ns,
            format,
            color,
            planes,
            bytes: bytes.to_vec(),
        }),
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        Picture::DmaBuf {
            width,
            height,
            sequence,
            timestamp_ns,
            fourcc,
            modifier,
            color,
            planes,
        } => {
            if !(1..=4).contains(&planes.len()) {
                return Err(Error::invalid("Expected 1 to 4 DMA-BUF planes"));
            }
            let gamma_lut = if bytes.is_empty() {
                None
            } else {
                Some(
                    GammaLut::from_le_bytes(bytes)
                        .ok_or_else(|| Error::invalid("Invalid DRM gamma LUT"))?,
                )
            };
            let planes = planes
                .into_iter()
                .map(|p| {
                    Ok(DmaBufPlane {
                        dma_buf: duplicate(p.fd)?,
                        acquire_fence: p.acquire_fence.map(duplicate).transpose()?,
                        pitch: p.pitch,
                        offset: p.offset,
                    })
                })
                .collect::<Result<_>>()?;
            let color = match color {
                DrmColor::Unknown => FrameColor::Unknown,
                DrmColor::Srgb => FrameColor::Srgb,
                DrmColor::Bt2020Pq(data) => FrameColor::Bt2020Pq(data),
            };
            EncoderFrame::DmaBuf(DmaBufFrame {
                width,
                height,
                sequence,
                timestamp_ns,
                fourcc,
                modifier,
                color,
                planes,
                gamma_lut,
            })
        }
    };
    frame.validate().map_err(Error::invalid)?;
    Ok(frame)
}

pub(crate) fn encode_frame(frame: &EncoderFrame) -> Result<Vec<u8>> {
    encode_submission(frame, &[])
}

fn submission(picture: Picture, body: &[u8], regions: &[Region]) -> Result<Vec<u8>> {
    if regions.is_empty() {
        return packet(picture, body);
    }
    #[derive(Serialize)]
    struct Envelope<'a> {
        frame: Picture,
        regions: &'a [Region],
    }
    packet(
        Envelope {
            frame: picture,
            regions,
        },
        body,
    )
}

fn encode_submission(frame: &EncoderFrame, regions: &[Region]) -> Result<Vec<u8>> {
    let packet = |picture, body: &[u8]| submission(picture, body, regions);
    match frame {
        EncoderFrame::Cpu(f) => packet(
            Picture::Cpu {
                width: f.width,
                height: f.height,
                sequence: f.sequence,
                timestamp_ns: f.timestamp_ns,
                format: f.format,
                color: f.color,
                planes: f.planes.clone(),
            },
            &f.bytes,
        ),
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        EncoderFrame::DmaBuf(f) => packet(
            Picture::DmaBuf {
                width: f.width,
                height: f.height,
                sequence: f.sequence,
                timestamp_ns: f.timestamp_ns,
                fourcc: f.fourcc,
                modifier: f.modifier,
                color: match f.color {
                    FrameColor::Unknown => DrmColor::Unknown,
                    FrameColor::Srgb => DrmColor::Srgb,
                    FrameColor::Bt2020Pq(data) => DrmColor::Bt2020Pq(data),
                },
                planes: f
                    .planes
                    .iter()
                    .map(|p| Plane {
                        fd: p.dma_buf.as_raw_fd(),
                        acquire_fence: p.acquire_fence.as_ref().map(AsRawFd::as_raw_fd),
                        pitch: p.pitch,
                        offset: p.offset,
                    })
                    .collect(),
            },
            &f.gamma_lut
                .as_ref()
                .map(GammaLut::to_le_bytes)
                .unwrap_or_default(),
        ),
        EncoderFrame::Native(_) => Err(Error::unsupported()),
    }
}

/// Lend handles only while this frame and all its resource owners are live.
pub(crate) fn invoke_frame(peer: &Peer, method: &str, frame: &EncoderFrame) -> Result<Vec<u8>> {
    invoke_submission(peer, method, frame, &[])
}

pub(super) fn invoke_submission(
    peer: &Peer,
    method: &str,
    frame: &EncoderFrame,
    regions: &[Region],
) -> Result<Vec<u8>> {
    frame.validate().map_err(Error::invalid)?;
    let mut views = Vec::new();
    let packet = match frame {
        EncoderFrame::Native(f) => submission(
            Picture::Native(native::Picture::borrow(f, &mut views)),
            &[],
            regions,
        )?,
        EncoderFrame::Cpu(f) => {
            views.push(View::bytes("pixels", &f.bytes));
            encode_submission(frame, regions)?
        }
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        EncoderFrame::DmaBuf(f) => {
            const PLANES: [&str; 4] = ["plane0", "plane1", "plane2", "plane3"];
            const FENCES: [&str; 4] = ["fence0", "fence1", "fence2", "fence3"];
            // fd zero is valid. Views reserve zero for missing resources.
            let address = |fd: &OwnedFd| {
                std::num::NonZeroUsize::new(fd.as_raw_fd() as usize + 1).expect("nonnegative fd")
            };
            for (i, p) in f.planes.iter().enumerate() {
                views.push(View::new(PLANES[i], "dmabuf.fd", address(&p.dma_buf), 0));
                if let Some(fence) = &p.acquire_fence {
                    views.push(View::new(FENCES[i], "sync.fd", address(fence), 0));
                }
            }
            encode_submission(frame, regions)?
        }
    };
    peer.invoke_borrowed(method, &packet, &views)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Unit {
    Output {
        sequence: u64,
        timestamp_ns: u64,
        keyframe: bool,
        after_reference_invalidation: bool,
        pyrowave: Option<PyroWaveFrame>,
    },
    Pending,
    Complete,
    Err(EncoderError),
}

pub(crate) fn decode_output(input: &[u8]) -> EncoderResult<DrainResult> {
    let (header, bytes) = split(input).map_err(|_| bad_reply())?;
    match parse(header).map_err(|_| bad_reply())? {
        Unit::Output {
            sequence,
            timestamp_ns,
            keyframe,
            after_reference_invalidation,
            pyrowave,
        } if !bytes.is_empty() => Ok(DrainResult::Output(AccessUnit {
            sequence,
            timestamp_ns,
            keyframe,
            after_reference_invalidation,
            pyrowave,
            bytes: bytes.to_vec(),
        })),
        Unit::Pending if bytes.is_empty() => Ok(DrainResult::Pending),
        Unit::Complete if bytes.is_empty() => Ok(DrainResult::Complete),
        Unit::Err(error) if bytes.is_empty() => Err(error.validated()),
        _ => Err(bad_reply()),
    }
}

pub(crate) fn encode_output(output: EncoderResult<DrainResult>) -> Result<Vec<u8>> {
    match output {
        Ok(DrainResult::Output(u)) => packet(
            Unit::Output {
                sequence: u.sequence,
                timestamp_ns: u.timestamp_ns,
                keyframe: u.keyframe,
                after_reference_invalidation: u.after_reference_invalidation,
                pyrowave: u.pyrowave,
            },
            &u.bytes,
        ),
        Ok(DrainResult::Pending) => packet(Unit::Pending, &[]),
        Ok(DrainResult::Complete) => packet(Unit::Complete, &[]),
        Err(error) => packet(Unit::Err(error.validated()), &[]),
    }
}
