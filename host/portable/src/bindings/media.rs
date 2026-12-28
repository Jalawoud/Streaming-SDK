use super::{Codec, Error, PixelFormat, Reply};
use crate::{ffi::*, validate};
use std::{fmt, marker::PhantomData, num::NonZeroUsize, ptr, slice};

const MAX_PLANES: usize = VS_MAX_PLANES as usize;

/// Installed entry points. Presence alone conveys no permission and does
/// not guarantee a particular interface or format.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Capabilities(pub(super) u32);

impl Capabilities {
    pub fn prepare(self) -> bool {
        self.0 & VS_CAP_PREPARE != 0
    }
    pub fn event(self) -> bool {
        self.0 & VS_CAP_EVENT != 0
    }
    pub fn invoke(self) -> bool {
        self.0 & VS_CAP_INVOKE != 0
    }
    pub fn observe(self) -> bool {
        self.0 & VS_CAP_OBSERVE != 0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RawFormat {
    Cpu(PixelFormat),
    DmaBuf { fourcc: u32, modifier: u64 },
    D3d11(PixelFormat),
    CvPixelBuffer(PixelFormat),
    AHardwareBuffer(PixelFormat),
}

/// A read-only, callback-scoped plane. Handles and fence descriptors are
/// borrowed. Never close them, mutate their contents or retain them for
/// later work. Wait for any DMA-BUF acquire fence before reading. Native
/// importers must verify the resource's actual layout before access. The
/// declared dimensions and format alone cannot establish device access.
#[derive(Clone, Copy)]
pub struct Plane<'a> {
    data: &'a [u8],
    handle: u64,
    offset: u64,
    stride: u32,
    acquire_fence: i32,
    // None identifies CPU storage, even for an empty slice. An empty
    // slice can never become DMA-BUF file descriptor zero.
    native_layout: Option<(RawFormat, u32, u32)>,
    // Native surfaces may be thread-affine.
    _scope: PhantomData<&'a *const ()>,
}

impl Default for Plane<'_> {
    fn default() -> Self {
        Self::cpu(&[], 0)
    }
}

impl<'a> Plane<'a> {
    pub fn cpu(data: &'a [u8], stride: u32) -> Self {
        Self {
            data,
            stride,
            handle: 0,
            offset: 0,
            acquire_fence: -1,
            native_layout: None,
            _scope: PhantomData,
        }
    }

    /// Borrow file descriptors for a DMA-BUF plane and its optional
    /// acquire fence. Importers must verify device support and the actual
    /// resource layout before use. A file descriptor alone proves neither.
    #[cfg(unix)]
    pub fn dma_buf(
        buffer: std::os::fd::BorrowedFd<'a>,
        offset: u32,
        stride: u32,
        acquire_fence: Option<std::os::fd::BorrowedFd<'a>>,
        fourcc: u32,
        modifier: u64,
        dimensions: (u32, u32),
    ) -> Self {
        use std::os::fd::AsRawFd;
        Self {
            handle: buffer.as_raw_fd() as u64,
            offset: offset.into(),
            stride,
            acquire_fence: acquire_fence.map_or(-1, |fd| fd.as_raw_fd()),
            native_layout: Some((
                RawFormat::DmaBuf { fourcc, modifier },
                dimensions.0,
                dimensions.1,
            )),
            ..Self::default()
        }
    }

    /// Borrow a ready D3D11 texture through a shared NT handle.
    ///
    /// # Safety
    /// Borrow the original owner's shared NT handle and retain that owner
    /// for immutable access. Consumers must import this token through the
    /// OS and reject failed or incompatible imports. Never dereference it.
    pub unsafe fn d3d11<T: ?Sized>(
        _owner: &'a T,
        handle: NonZeroUsize,
        subresource: u32,
        format: PixelFormat,
        dimensions: (u32, u32),
    ) -> Self {
        Self {
            handle: handle.get() as u64,
            offset: subresource.into(),
            native_layout: Some((RawFormat::D3d11(format), dimensions.0, dimensions.1)),
            ..Self::default()
        }
    }

    /// Borrow a Core Video pixel buffer.
    ///
    /// # Safety
    /// The handle must be a live CVPixelBufferRef.
    /// The owner must retain the reference and keep the surface ready for
    /// immutable reads for the entire borrow.
    ///
    /// ```compile_fail
    /// use std::num::NonZeroUsize;
    /// use streaming_portable::bindings::{Plane, PixelFormat};
    /// let _ = Plane::cv_pixel_buffer(&(), NonZeroUsize::MIN, PixelFormat::Rgba8, (1, 1));
    /// ```
    pub unsafe fn cv_pixel_buffer<T: ?Sized>(
        _owner: &'a T,
        handle: NonZeroUsize,
        format: PixelFormat,
        dimensions: (u32, u32),
    ) -> Self {
        Self {
            handle: handle.get() as u64,
            native_layout: Some((RawFormat::CvPixelBuffer(format), dimensions.0, dimensions.1)),
            ..Self::default()
        }
    }

    /// Borrow an Android hardware buffer.
    ///
    /// # Safety
    /// The handle must be a live AHardwareBuffer pointer.
    /// The owner must retain it and ensure its contents are ready
    /// for immutable reads for the entire borrow.
    pub unsafe fn hardware_buffer<T: ?Sized>(
        _owner: &'a T,
        handle: NonZeroUsize,
        format: PixelFormat,
        dimensions: (u32, u32),
    ) -> Self {
        Self {
            handle: handle.get() as u64,
            native_layout: Some((
                RawFormat::AHardwareBuffer(format),
                dimensions.0,
                dimensions.1,
            )),
            ..Self::default()
        }
    }

    fn matches(self, format: RawFormat, width: u32, height: u32) -> bool {
        match self.native_layout {
            None => matches!(format, RawFormat::Cpu(_)),
            Some(layout) => layout == (format, width, height),
        }
    }

    pub fn data(self) -> &'a [u8] {
        self.data
    }
    pub fn stride(self) -> u32 {
        self.stride
    }
    pub fn handle(self) -> u64 {
        self.handle
    }
    pub fn offset(self) -> u64 {
        self.offset
    }
    pub fn acquire_fence(self) -> i32 {
        self.acquire_fence
    }

    fn descriptor(self) -> vs_plane {
        vs_plane {
            data: if self.data.is_empty() {
                ptr::null()
            } else {
                self.data.as_ptr()
            },
            size: self.data.len(),
            handle: self.handle,
            offset: self.offset,
            stride: self.stride,
            acquire_fence: self.acquire_fence,
        }
    }
}

impl fmt::Debug for Plane<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Plane")
            .field("size", &self.data.len())
            .field("stride", &self.stride)
            .finish_non_exhaustive()
    }
}

/// A borrowed, immutable video frame or packet. The host retains all
/// storage. Complete every read synchronously before returning.
///
/// ```compile_fail
/// use streaming_portable::bindings::Media;
/// fn retain(packet: Media<'_>) -> Media<'static> { packet }
/// ```
#[derive(Clone, Copy)]
pub enum Media<'a> {
    RawVideo {
        sequence: u64,
        timestamp_ns: u64,
        width: u32,
        height: u32,
        format: RawFormat,
        planes: &'a [Plane<'a>],
    },
    CodedVideo {
        sequence: u64,
        timestamp_ns: u64,
        codec: Codec,
        keyframe: bool,
        after_invalidation: bool,
        data: &'a [u8],
    },
    Opus {
        sequence: u64,
        timestamp_ns: u64,
        data: &'a [u8],
    },
}

impl fmt::Debug for Media<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RawVideo {
                sequence,
                width,
                height,
                format,
                ..
            } => f
                .debug_struct("RawVideo")
                .field("sequence", sequence)
                .field("width", width)
                .field("height", height)
                .field("format", format)
                .finish_non_exhaustive(),
            Self::CodedVideo {
                sequence,
                codec,
                data,
                ..
            } => f
                .debug_struct("CodedVideo")
                .field("sequence", sequence)
                .field("codec", codec)
                .field("size", &data.len())
                .finish_non_exhaustive(),
            Self::Opus { sequence, data, .. } => f
                .debug_struct("Opus")
                .field("sequence", sequence)
                .field("size", &data.len())
                .finish_non_exhaustive(),
        }
    }
}

impl Media<'_> {
    // Keep descriptors on the stack. Pixel and packet data stay in their
    // original allocation throughout the call in either direction.
    pub(super) fn send<T>(self, call: impl FnOnce(&vs_media) -> Reply<T>) -> Reply<T> {
        let mut descriptors = [vs_plane::default(); MAX_PLANES];
        let mut raw = vs_media {
            storage: VS_CPU,
            plane_count: 1,
            ..Default::default()
        };
        match self {
            Self::RawVideo {
                sequence,
                timestamp_ns,
                width,
                height,
                format,
                planes,
            } => {
                if !(1..=MAX_PLANES).contains(&planes.len()) {
                    return Err(Error::invalid("Expected one to four raw planes"));
                }
                raw.kind = VS_RAW_VIDEO;
                raw.sequence = sequence;
                raw.timestamp_ns = timestamp_ns;
                raw.width = width;
                raw.height = height;
                (raw.storage, raw.format, raw.modifier) = match format {
                    RawFormat::Cpu(f) => (VS_CPU, f as u32, 0),
                    RawFormat::DmaBuf { fourcc, modifier } => (VS_DMABUF, fourcc, modifier),
                    RawFormat::D3d11(f) => (VS_D3D11, f as u32, 0),
                    RawFormat::CvPixelBuffer(f) => (VS_CV_PIXEL_BUFFER, f as u32, 0),
                    RawFormat::AHardwareBuffer(f) => (VS_AHARDWAREBUFFER, f as u32, 0),
                };
                raw.plane_count = planes.len();
                for (descriptor, plane) in descriptors.iter_mut().zip(planes) {
                    if !plane.matches(format, width, height) {
                        return Err(Error::invalid(
                            "Plane storage or layout differs from the borrowed resource",
                        ));
                    }
                    *descriptor = plane.descriptor();
                }
            }
            Self::CodedVideo {
                sequence,
                timestamp_ns,
                codec,
                keyframe,
                after_invalidation,
                data,
            } => {
                raw.kind = VS_CODED_VIDEO;
                raw.sequence = sequence;
                raw.timestamp_ns = timestamp_ns;
                raw.format = codec as u32;
                if keyframe {
                    raw.flags |= VS_KEYFRAME;
                }
                if after_invalidation {
                    raw.flags |= VS_AFTER_INVALIDATION;
                }
                descriptors[0] = Plane::cpu(data, 0).descriptor();
            }
            Self::Opus {
                sequence,
                timestamp_ns,
                data,
            } => {
                raw.kind = VS_OPUS;
                raw.sequence = sequence;
                raw.timestamp_ns = timestamp_ns;
                descriptors[0] = Plane::cpu(data, 0).descriptor();
            }
        }
        raw.planes = descriptors.as_ptr();
        call(&raw)
    }
}

/// The caller guarantees initialized, immutable descriptors and CPU data
/// for this callback. Any native access by the observer requires a ready
/// resource of the declared type for the duration of the call.
pub(super) unsafe fn receive<T>(
    raw: &vs_media,
    call: impl FnOnce(Media<'_>) -> Reply<T>,
) -> Reply<T> {
    // SAFETY: the caller supplies the declared backing storage. Check the
    // shape before constructing any borrowed CPU slices.
    if !unsafe { validate::media(raw) } {
        return Err(Error::invalid("Invalid media description"));
    }
    // SAFETY: validation confirmed a non-null pointer and 1..=4 descriptors.
    let descriptors = unsafe { slice::from_raw_parts(raw.planes, raw.plane_count) };
    let sequence = raw.sequence;
    let timestamp_ns = raw.timestamp_ns;
    let bytes = |source: &vs_plane| {
        // SAFETY: invoked only for validated CPU storage. Each associated
        // slice is nonempty, readable, immutable and at most isize::MAX bytes.
        unsafe { slice::from_raw_parts(source.data, source.size) }
    };
    if raw.kind == VS_RAW_VIDEO {
        let format = match raw.storage {
            VS_CPU => RawFormat::Cpu(raw.format.try_into()?),
            VS_DMABUF => RawFormat::DmaBuf {
                fourcc: raw.format,
                modifier: raw.modifier,
            },
            VS_D3D11 => RawFormat::D3d11(raw.format.try_into()?),
            VS_CV_PIXEL_BUFFER => RawFormat::CvPixelBuffer(raw.format.try_into()?),
            VS_AHARDWAREBUFFER => RawFormat::AHardwareBuffer(raw.format.try_into()?),
            _ => return Err(Error::invalid("Unrecognized media storage")),
        };
        let mut planes = [Plane::default(); MAX_PLANES];
        for (dest, source) in planes.iter_mut().zip(descriptors) {
            *dest = if raw.storage == VS_CPU {
                Plane::cpu(bytes(source), source.stride)
            } else {
                // The ABI host vouches for native descriptors. Bind the
                // borrowed origin even if the observer forwards this view.
                Plane {
                    handle: source.handle,
                    offset: source.offset,
                    stride: source.stride,
                    acquire_fence: source.acquire_fence,
                    native_layout: Some((format, raw.width, raw.height)),
                    ..Plane::default()
                }
            };
        }
        return call(Media::RawVideo {
            sequence,
            timestamp_ns,
            width: raw.width,
            height: raw.height,
            format,
            planes: &planes[..raw.plane_count],
        });
    }
    // Valid packets always have one CPU plane.
    let data = bytes(&descriptors[0]);
    call(match raw.kind {
        VS_CODED_VIDEO => Media::CodedVideo {
            sequence,
            timestamp_ns,
            codec: raw.format.try_into()?,
            keyframe: raw.flags & VS_KEYFRAME != 0,
            after_invalidation: raw.flags & VS_AFTER_INVALIDATION != 0,
            data,
        },
        VS_OPUS => Media::Opus {
            sequence,
            timestamp_ns,
            data,
        },
        _ => return Err(Error::invalid("Unrecognized media kind")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bindings::{Completion, Status};

    #[test]
    fn native_layout_stays_bound_when_an_observer_forwards_the_plane() {
        fn view<'a>(format: RawFormat, planes: &'a [Plane<'a>]) -> Media<'a> {
            Media::RawVideo {
                sequence: 1,
                timestamp_ns: 0,
                width: 16,
                height: 9,
                format,
                planes,
            }
        }
        let formats = [
            RawFormat::D3d11(PixelFormat::Bgra8),
            RawFormat::D3d11(PixelFormat::Rgba8),
            RawFormat::CvPixelBuffer(PixelFormat::Bgra8),
            RawFormat::AHardwareBuffer(PixelFormat::Bgra8),
        ];
        for format in formats {
            // Exercise the private descriptor conversion with inert metadata.
            // No graphics API or external native plugin sees this token.
            let planes = [Plane {
                handle: 73,
                native_layout: Some((format, 16, 9)),
                ..Plane::default()
            }];
            let result = view(format, &planes).send(|descriptor| {
                // SAFETY: send() keeps the plane descriptors live. The
                // receiver reads metadata only and does not import resources.
                unsafe {
                    receive(descriptor, |media| {
                        let Media::RawVideo {
                            planes,
                            format: seen,
                            ..
                        } = media
                        else {
                            panic!("unexpected media")
                        };
                        assert_eq!(seen, format);
                        assert_eq!(planes[0].handle(), 73);
                        for other in formats {
                            if other != format {
                                let bad = view(other, planes)
                                    .send::<()>(|_| panic!("relabel reached dispatch"));
                                assert_eq!(bad.unwrap_err().status, Status::Invalid);
                            }
                        }
                        view(format, planes).send(|_| Ok(Completion::fulfilled(())))
                    })
                }
            });
            assert_eq!(result, Ok(Completion::fulfilled(())));
        }
    }
}
