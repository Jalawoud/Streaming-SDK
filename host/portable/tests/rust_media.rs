#![forbid(unsafe_code)]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use vibeshine_portable::bindings::*;

fn raw<'a>(format: RawFormat, planes: &'a [Plane<'a>]) -> Media<'a> {
    Media::RawVideo {
        sequence: u64::MAX,
        timestamp_ns: u64::MAX - 1,
        width: 3,
        height: 3,
        format,
        planes,
    }
}

#[test]
fn observation_requires_opt_in_and_preserves_payload_addresses() {
    struct SessionOnly;
    impl Plugin for SessionOnly {}

    struct Inspect {
        y: usize,
        uv: usize,
        calls: Arc<AtomicUsize>,
    }
    impl Plugin for Inspect {
        const OBSERVE_MEDIA: bool = true;
        fn observe(&mut self, stream: &Stream, media: Media<'_>) -> Reply<()> {
            assert_eq!(stream.generation, 7);
            match media {
                Media::RawVideo {
                    sequence: u64::MAX,
                    timestamp_ns,
                    width: 3,
                    height: 3,
                    format: RawFormat::Cpu(PixelFormat::Nv12),
                    planes,
                } => {
                    assert_eq!(timestamp_ns, u64::MAX - 1);
                    assert_eq!(planes.len(), 2);
                    assert_eq!(planes[0].data().as_ptr().addr(), self.y);
                    assert_eq!(planes[0].stride(), 4);
                    assert_eq!(planes[0].data().len(), 11);
                    assert_eq!(planes[1].data().as_ptr().addr(), self.uv);
                    assert_eq!(planes[1].stride(), 4);
                    assert_eq!(planes[1].data(), &[11; 8]);
                }
                Media::CodedVideo {
                    sequence: 9,
                    timestamp_ns: 42,
                    codec: Codec::PyroWave,
                    keyframe: true,
                    after_invalidation: true,
                    data,
                } => assert_eq!(data.as_ptr().addr(), self.y),
                Media::Opus {
                    sequence: 12,
                    timestamp_ns: 0,
                    data,
                } => {
                    assert_eq!(data.as_ptr().addr(), self.uv)
                }
                _ => panic!("unexpected media"),
            }
            self.calls.fetch_add(1, Ordering::Relaxed);
            Ok(Completion::fulfilled(()))
        }
    }
    let y = [10; 11]; // No padding after the last active row.
    let uv = [11; 8];
    let stream = Stream {
        generation: 7,
        ..Stream::default()
    };
    let planes = [Plane::cpu(&y, 4), Plane::cpu(&uv, 4)];
    let format = RawFormat::Cpu(PixelFormat::Nv12);
    let video = raw(format, &planes);
    let mut normal = Host::attach(SessionOnly).unwrap();
    assert!(!normal.capabilities().observe());
    assert!(normal.capabilities().prepare() && normal.capabilities().event());
    assert_eq!(
        normal.observe(&stream, video).unwrap_err().status,
        Status::Unsupported
    );

    let calls = Arc::new(AtomicUsize::new(0));
    let mut host = Host::attach(Inspect {
        y: y.as_ptr().addr(),
        uv: uv.as_ptr().addr(),
        calls: calls.clone(),
    })
    .unwrap();
    assert!(host.capabilities().observe());
    for invalid in [
        raw(format, &[]),
        raw(format, &planes[..1]),
        raw(format, &[Plane::cpu(&y, 4), Plane::cpu(&uv[..7], 4)]),
        raw(format, &[Plane::cpu(&y, 4); 5]),
        Media::Opus {
            sequence: 0,
            timestamp_ns: 0,
            data: &[],
        },
    ] {
        assert_eq!(
            host.observe(&stream, invalid).unwrap_err().status,
            Status::Invalid
        );
    }
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    for media in [
        video,
        Media::CodedVideo {
            sequence: 9,
            timestamp_ns: 42,
            codec: Codec::PyroWave,
            keyframe: true,
            after_invalidation: true,
            data: &y,
        },
        Media::Opus {
            sequence: 12,
            timestamp_ns: 0,
            data: &uv,
        },
    ] {
        assert_eq!(host.observe(&stream, media), Ok(Completion::fulfilled(())));
    }
    assert_eq!(calls.load(Ordering::Relaxed), 3);
}

#[test]
fn empty_cpu_storage_never_becomes_dma_buf_descriptor_zero() {
    struct Never;
    impl Plugin for Never {
        const OBSERVE_MEDIA: bool = true;
        fn observe(&mut self, _: &Stream, _: Media<'_>) -> Reply<()> {
            panic!("CPU bytes relabeled as an OS descriptor")
        }
    }
    let mut host = Host::attach(Never).unwrap();
    let dma = RawFormat::DmaBuf {
        fourcc: u32::from_le_bytes(*b"NV12"),
        modifier: 0,
    };
    for plane in [Plane::cpu(&[], 64), Plane::default(), Plane::cpu(&[1], 64)] {
        let result = host.observe(&Stream::default(), raw(dma, &[plane]));
        assert_eq!(result.unwrap_err().status, Status::Invalid);
    }
}

#[cfg(unix)]
#[test]
fn borrowed_dma_buf_descriptors_cannot_be_relabeled() {
    use std::{
        fs::File,
        os::fd::{AsFd, AsRawFd},
    };
    // The observer checks identity only and never attempts device import.
    let surface = File::open("/dev/null").unwrap();
    let fence = File::open("/dev/null").unwrap();
    let fourcc = u32::from_le_bytes(*b"NV12");
    let dma = RawFormat::DmaBuf {
        fourcc,
        modifier: u64::MAX,
    };
    let planes = [
        Plane::dma_buf(surface.as_fd(), 0, 256, None, fourcc, u64::MAX, (3, 3)),
        Plane::dma_buf(
            surface.as_fd(),
            4096,
            128,
            Some(fence.as_fd()),
            fourcc,
            u64::MAX,
            (3, 3),
        ),
    ];
    struct Inspect(RawFormat, u64, i32);
    impl Plugin for Inspect {
        const OBSERVE_MEDIA: bool = true;
        fn observe(&mut self, _: &Stream, media: Media<'_>) -> Reply<()> {
            let Media::RawVideo {
                format,
                planes,
                width: 3,
                height: 3,
                ..
            } = media
            else {
                panic!("unexpected dimensions")
            };
            assert_eq!(format, self.0);
            assert_eq!(planes.len(), 2);
            assert!(
                planes
                    .iter()
                    .all(|p| p.data().is_empty() && p.handle() == self.1)
            );
            assert_eq!(planes[0].acquire_fence(), -1);
            assert_eq!(planes[1].offset(), 4096);
            assert_eq!(planes[1].stride(), 128);
            assert_eq!(planes[1].acquire_fence(), self.2);
            Ok(Completion::fulfilled(()))
        }
    }
    let stream = Stream::default();
    let mut host =
        Host::attach(Inspect(dma, surface.as_raw_fd() as u64, fence.as_raw_fd())).unwrap();
    for other in [
        RawFormat::DmaBuf {
            fourcc,
            modifier: 0,
        },
        RawFormat::DmaBuf {
            fourcc: 1,
            modifier: u64::MAX,
        },
        RawFormat::CvPixelBuffer(PixelFormat::Nv12),
        RawFormat::AHardwareBuffer(PixelFormat::Nv12),
        RawFormat::D3d11(PixelFormat::Nv12),
    ] {
        assert_eq!(
            host.observe(&stream, raw(other, &planes))
                .unwrap_err()
                .status,
            Status::Invalid
        );
    }
    let mut resized = raw(dma, &planes);
    if let Media::RawVideo { height, .. } = &mut resized {
        *height = 33;
    }
    assert_eq!(
        host.observe(&stream, resized).unwrap_err().status,
        Status::Invalid
    );
    assert_eq!(
        host.observe(&stream, raw(dma, &planes)),
        Ok(Completion::fulfilled(()))
    );
    surface.metadata().unwrap();
    fence.metadata().unwrap();
}

#[test]
fn invalid_observer_outcomes_and_panics_leave_delivery_and_recovery_intact() {
    struct Observer;
    impl Plugin for Observer {
        const OBSERVE_MEDIA: bool = true;
        fn observe(&mut self, _: &Stream, media: Media<'_>) -> Reply<()> {
            match media {
                Media::Opus { sequence: 1, .. } => panic!("observation failed"),
                Media::Opus { sequence: 2, .. } => Ok(Completion {
                    outcome: Outcome::Degraded(Diagnostic::new(" ", "No sample collected")),
                    value: (),
                }),
                _ => Ok(Completion::fulfilled(())),
            }
        }
    }
    let mut host = Host::attach(Observer).unwrap();
    let data = [7, 19, 23];
    let mut observe = |sequence| {
        host.observe(
            &Stream::default(),
            Media::Opus {
                sequence,
                timestamp_ns: 0,
                data: &data,
            },
        )
    };
    assert_eq!(observe(1).unwrap_err().status, Status::Failed);
    assert_eq!(observe(2).unwrap_err().status, Status::Contract);
    assert_eq!(observe(3), Ok(Completion::fulfilled(())));
    assert_eq!(data, [7, 19, 23]);
}
