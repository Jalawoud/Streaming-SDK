//! Native inputs are named, host-retained registrations. Outbound planes are
//! visible only for the synchronous observer callback, including CPU bytes.
use super::*;
use std::num::NonZeroUsize;

const PLANES: [&str; ffi::VS_MAX_PLANES as usize] = ["plane0", "plane1", "plane2", "plane3"];
const FENCES: [&str; ffi::VS_MAX_PLANES as usize] = ["fence0", "fence1", "fence2", "fence3"];
const DMABUF: &str = "dmabuf.fd";
const FENCE: &str = "sync.fd";
const D3D11: &str = "d3d11.texture";
const CV: &str = "cv.pixel_buffer";
const ANDROID: &str = "android.hardware_buffer";

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kind {
    Raw,
    Video,
    Opus,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Observation<M> {
    pub stream: StreamInfo,
    pub media: M,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CpuPlane {
    stride: u32,
    size: usize,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Cpu {
    Raw {
        sequence: u64,
        timestamp_ns: u64,
        width: u32,
        height: u32,
        format: u32,
        planes: Vec<CpuPlane>,
    },
    Video {
        sequence: u64,
        timestamp_ns: u64,
        codec: u32,
        keyframe: bool,
        after_invalidation: bool,
    },
    Opus {
        sequence: u64,
        timestamp_ns: u64,
    },
}

fn plane_count(n: usize) -> Result<()> {
    if !(1..=PLANES.len()).contains(&n) {
        return Err(Error::invalid("Expected one to four portable planes"));
    }
    Ok(())
}

impl Cpu {
    pub(super) fn kind(&self) -> Kind {
        match self {
            Self::Raw { .. } => Kind::Raw,
            Self::Video { .. } => Kind::Video,
            Self::Opus { .. } => Kind::Opus,
        }
    }

    pub(super) fn observe(
        self,
        host: &mut vs::Host,
        stream: &vs::Stream,
        mut data: &[u8],
    ) -> Result<vs::Reply<()>> {
        let mut borrowed = Vec::new();
        let media = match self {
            Self::Raw {
                sequence,
                timestamp_ns,
                width,
                height,
                format,
                planes,
            } => {
                plane_count(planes.len())?;
                for plane in planes {
                    let (bytes, rest) = data
                        .split_at_checked(plane.size)
                        .ok_or_else(|| Error::invalid("Incomplete portable plane"))?;
                    borrowed.push(vs::Plane::cpu(bytes, plane.stride));
                    data = rest;
                }
                if !data.is_empty() {
                    return Err(Error::invalid("Unexpected data after portable planes"));
                }
                vs::Media::RawVideo {
                    sequence,
                    timestamp_ns,
                    width,
                    height,
                    format: vs::RawFormat::Cpu(format.try_into().map_err(Error::invalid)?),
                    planes: &borrowed,
                }
            }
            Self::Video {
                sequence,
                timestamp_ns,
                codec,
                keyframe,
                after_invalidation,
            } => vs::Media::CodedVideo {
                sequence,
                timestamp_ns,
                keyframe,
                after_invalidation,
                data,
                codec: codec.try_into().map_err(Error::invalid)?,
            },
            Self::Opus {
                sequence,
                timestamp_ns,
            } => vs::Media::Opus {
                sequence,
                timestamp_ns,
                data,
            },
        };
        Ok(host.observe(stream, media))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NativeFrame {
    sequence: u64,
    timestamp_ns: u64,
    width: u32,
    height: u32,
    surface: Surface,
}

#[derive(Deserialize)]
#[serde(tag = "storage", rename_all = "snake_case", deny_unknown_fields)]
enum Surface {
    #[cfg(unix)]
    #[serde(rename = "dmabuf")]
    DmaBuf {
        fourcc: u32,
        modifier: u64,
        planes: Vec<DmaPlane>,
    },
    #[serde(rename = "d3d11")]
    D3d11 {
        resource: String,
        format: u32,
        subresource: u32,
    },
    CvPixelBuffer {
        resource: String,
        format: u32,
    },
    HardwareBuffer {
        resource: String,
        format: u32,
    },
}

#[cfg(unix)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DmaPlane {
    resource: String,
    offset: u32,
    stride: u32,
    acquire_fence: Option<String>,
}

fn surface(name: &str, kind: &str) -> Result<Resource> {
    let owner = resource(name, kind)?;
    if owner.len() != 0 {
        return Err(Error::invalid(
            "Expected an opaque portable surface or fence",
        ));
    }
    Ok(owner)
}

#[cfg(unix)]
fn duplicate(name: &str, kind: &str) -> Result<std::os::fd::OwnedFd> {
    use std::os::fd::BorrowedFd;
    let owner = surface(name, kind)?;
    let fd = i32::try_from(owner.address().get() - 1)
        .map_err(|_| Error::invalid("Invalid portable descriptor"))?;
    // SAFETY: the trusted registration holds the original descriptor live
    // and stores fd + 1. The duplicate lives through observer return only.
    let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
    borrowed.try_clone_to_owned().map_err(Error::failed)
}

/// Callers check their own raw observation grant before resolving any resource.
pub(crate) fn observe_native(
    host: &mut vs::Host,
    stream: &vs::Stream,
    frame: NativeFrame,
) -> Result<vs::Reply<()>> {
    let dimensions = (frame.width, frame.height);
    let mut send = |format, planes: &[vs::Plane<'_>]| {
        Ok(host.observe(
            stream,
            vs::Media::RawVideo {
                sequence: frame.sequence,
                timestamp_ns: frame.timestamp_ns,
                width: frame.width,
                height: frame.height,
                format,
                planes,
            },
        ))
    };
    match frame.surface {
        #[cfg(unix)]
        Surface::DmaBuf {
            fourcc,
            modifier,
            planes,
        } => {
            use std::os::fd::AsFd;
            plane_count(planes.len())?;
            let mut handles = Vec::with_capacity(planes.len());
            for plane in &planes {
                let fd = duplicate(&plane.resource, DMABUF)?;
                let fence = plane
                    .acquire_fence
                    .as_deref()
                    .map(|name| duplicate(name, FENCE))
                    .transpose()?;
                handles.push((fd, fence));
            }
            let planes = planes
                .iter()
                .zip(&handles)
                .map(|(plane, (fd, fence))| {
                    vs::Plane::dma_buf(
                        fd.as_fd(),
                        plane.offset,
                        plane.stride,
                        fence.as_ref().map(AsFd::as_fd),
                        fourcc,
                        modifier,
                        dimensions,
                    )
                })
                .collect::<Vec<_>>();
            send(vs::RawFormat::DmaBuf { fourcc, modifier }, &planes)
        }
        Surface::D3d11 {
            resource,
            format,
            subresource,
        } => {
            let owner = surface(&resource, D3D11)?;
            let format = format.try_into().map_err(Error::invalid)?;
            // SAFETY: this kind pins the owner's ready, shared NT handle,
            // never an ID3D11Texture2D pointer. Importers verify its layout.
            let plane = unsafe {
                vs::Plane::d3d11(&owner, owner.address(), subresource, format, dimensions)
            };
            send(vs::RawFormat::D3d11(format), &[plane])
        }
        Surface::CvPixelBuffer { resource, format } => {
            let owner = surface(&resource, CV)?;
            let format = format.try_into().map_err(Error::invalid)?;
            // SAFETY: the owner retains a ready, immutable CVPixelBufferRef.
            let plane =
                unsafe { vs::Plane::cv_pixel_buffer(&owner, owner.address(), format, dimensions) };
            send(vs::RawFormat::CvPixelBuffer(format), &[plane])
        }
        Surface::HardwareBuffer { resource, format } => {
            let owner = surface(&resource, ANDROID)?;
            let format = format.try_into().map_err(Error::invalid)?;
            // SAFETY: this kind retains the ready AHardwareBuffer through send.
            let plane =
                unsafe { vs::Plane::hardware_buffer(&owner, owner.address(), format, dimensions) };
            send(vs::RawFormat::AHardwareBuffer(format), &[plane])
        }
    }
}

fn descriptor(fd: u64) -> Result<NonZeroUsize> {
    if fd > i32::MAX as u64 {
        return Err(Error::invalid("Invalid portable DMA-BUF descriptor"));
    }
    Ok(NonZeroUsize::new(fd as usize + 1).unwrap())
}

/// Only for the duration of the portable runtime's synchronous media borrow.
/// The caller selects the observer and decides how to handle its reply.
pub(crate) fn media_callback(
    peer: &Peer,
    method: &str,
    stream: &vs::Stream,
    media: vs::Media<'_>,
) -> Result<Vec<u8>> {
    use serde_json::json as object;
    let mut views = Vec::new();
    let metadata = match media {
        vs::Media::RawVideo {
            sequence,
            timestamp_ns,
            width,
            height,
            format,
            planes,
        } => {
            plane_count(planes.len())?;
            let (storage, kind, format, modifier) = match format {
                vs::RawFormat::Cpu(f) => ("cpu", "bytes", f as u32, 0),
                vs::RawFormat::DmaBuf { fourcc, modifier } => ("dmabuf", DMABUF, fourcc, modifier),
                vs::RawFormat::D3d11(f) => ("d3d11", D3D11, f as u32, 0),
                vs::RawFormat::CvPixelBuffer(f) => ("cv_pixel_buffer", CV, f as u32, 0),
                vs::RawFormat::AHardwareBuffer(f) => ("hardware_buffer", ANDROID, f as u32, 0),
            };
            let mut metadata = Vec::with_capacity(planes.len());
            for (i, plane) in planes.iter().enumerate() {
                let mut acquire_fence = None;
                if kind == "bytes" {
                    views.push(View::bytes(PLANES[i], plane.data()));
                } else {
                    let address = if kind == DMABUF {
                        if plane.acquire_fence() >= 0 {
                            acquire_fence = Some(FENCES[i]);
                            views.push(View::new(
                                FENCES[i],
                                FENCE,
                                descriptor(plane.acquire_fence() as u64)?,
                                0,
                            ));
                        }
                        descriptor(plane.handle())?
                    } else {
                        usize::try_from(plane.handle())
                            .ok()
                            .and_then(NonZeroUsize::new)
                            .ok_or_else(|| Error::invalid("Invalid portable native handle"))?
                    };
                    views.push(View::new(PLANES[i], kind, address, 0));
                }
                metadata.push(object!({
                    "view": PLANES[i], "offset": plane.offset(), "stride": plane.stride(),
                    "size": plane.data().len(), "acquire_fence": acquire_fence,
                }));
            }
            object!({
                "kind": "raw", "sequence": sequence, "timestamp_ns": timestamp_ns,
                "width": width, "height": height, "storage": storage, "format": format,
                "modifier": modifier, "planes": metadata,
            })
        }
        vs::Media::CodedVideo {
            sequence,
            timestamp_ns,
            codec,
            keyframe,
            after_invalidation,
            data,
        } => {
            views.push(View::bytes(PLANES[0], data));
            object!({
                "kind": "video", "sequence": sequence, "timestamp_ns": timestamp_ns,
                "codec": codec as u32, "keyframe": keyframe, "after_invalidation": after_invalidation,
                "view": PLANES[0], "size": data.len(),
            })
        }
        vs::Media::Opus {
            sequence,
            timestamp_ns,
            data,
        } => {
            views.push(View::bytes(PLANES[0], data));
            object!({
                "kind": "opus", "sequence": sequence, "timestamp_ns": timestamp_ns,
                "view": PLANES[0], "size": data.len(),
            })
        }
    };
    let header = object!({"stream": stream_info(stream), "media": metadata});
    peer.invoke_borrowed(method, &json(header)?, &views)
}
