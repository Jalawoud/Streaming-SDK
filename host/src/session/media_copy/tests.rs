use super::*;
use crate::encoder::{BitDepth, Chroma, Codec, CpuPlane};

#[test]
fn active_rows_exclude_padding_for_every_cpu_format() {
    use PixelFormat::*;
    for format in [
        Rgba8,
        Bgra8,
        Rgb10a2,
        Bgr10a2,
        Rgba16Float,
        Nv12,
        P010,
        I420,
        I444,
        I420P10,
        I444P10,
    ] {
        let mut frame = CpuFrame {
            width: 5,
            height: 3,
            format,
            color: None,
            sequence: 1,
            timestamp_ns: 2,
            bytes: vec![],
            planes: vec![],
        };
        let mut expected = vec![];
        for (n, &(x, y, sample_bytes)) in format.planes().iter().enumerate() {
            let row_bytes = 5usize.div_ceil(x) * sample_bytes;
            frame.bytes.push(0xef);
            frame.planes.push(CpuPlane {
                offset: frame.bytes.len(),
                stride: row_bytes + 7,
            });
            for row in 0..3usize.div_ceil(y) {
                let active = vec![(1 + n * 8 + row) as u8; row_bytes];
                frame.bytes.extend_from_slice(&active);
                frame.bytes.extend_from_slice(&[0xef; 7]);
                expected.extend_from_slice(&active);
            }
        }
        let mut packed = Vec::with_capacity(expected.len());
        let start = packed.as_ptr();
        let sample = Sample::copy_cpu(&frame, &mut packed).unwrap();
        assert_eq!(sample.planes().unwrap().1, expected.len());
        assert_eq!(packed, expected);
        assert_eq!(packed.as_ptr(), start);
        assert!(Sample::copy_cpu(&frame, &mut Vec::new()).is_err());
        let planes = std::mem::take(&mut frame.planes);
        assert!(Sample::copy_cpu(&frame, &mut packed).is_err());
        frame.planes = planes;
        frame.planes[0].offset = usize::MAX;
        assert!(Sample::copy_cpu(&frame, &mut packed).is_err());
        if frame.planes.len() > 1 {
            frame.planes[0].offset = frame.planes[1].offset;
            assert!(Sample::copy_cpu(&frame, &mut packed).is_err());
        }
    }
}

fn sample_frame(format: PixelFormat, width: u32, height: u32) -> CpuFrame {
    let mut frame = CpuFrame {
        width,
        height,
        format,
        color: None,
        sequence: 19,
        timestamp_ns: 23,
        bytes: vec![],
        planes: vec![],
    };
    for &(x, y, unit) in format.planes() {
        let stride = (width as usize).div_ceil(x) * unit + 3;
        let rows = (height as usize).div_ceil(y);
        frame.planes.push(CpuPlane {
            offset: frame.bytes.len(),
            stride,
        });
        for row in 0..rows {
            for col in 0..stride {
                frame
                    .bytes
                    .push((frame.planes.len() as u8) * 40 + row as u8 * 10 + col as u8);
            }
        }
    }
    frame
}

#[test]
fn sampled_odd_nv12_and_packed_pixels_are_rounded_and_bounded() {
    let nv12 = sample_frame(PixelFormat::Nv12, 5, 3);
    let mut out = Vec::with_capacity(Source::RawVideo.limit());
    let sample = Sample::sample_cpu(&nv12, &mut out, 2).unwrap();
    assert!(matches!(
        sample.layout,
        Layout::Cpu {
            width: 3,
            height: 2,
            format: PixelFormat::Nv12
        }
    ));
    // Y selects (0,0), (2,0), (4,0), then the same columns on row 2.
    assert_eq!(&out[..6], &[40, 42, 44, 60, 62, 64]);
    // Odd 5x3 NV12 has a 3-pair chroma plane; the sampled output has two pairs.
    assert_eq!(&out[6..10], &[80, 81, 84, 85]);

    let bgra = sample_frame(PixelFormat::Bgra8, 5, 3);
    let sample = Sample::sample_cpu(&bgra, &mut out, 2).unwrap();
    assert!(matches!(
        sample.layout,
        Layout::Cpu {
            width: 3,
            height: 2,
            format: PixelFormat::Bgra8
        }
    ));
    assert_eq!(
        &out[..12],
        &[40, 41, 42, 43, 48, 49, 50, 51, 56, 57, 58, 59]
    );
    assert_eq!(
        &out[12..],
        &[60, 61, 62, 63, 68, 69, 70, 71, 76, 77, 78, 79]
    );
    assert!(Sample::sample_cpu(&bgra, &mut out, 3).is_err());
    assert!(Sample::sample_cpu(&bgra, &mut out, 0).is_err());
    let too_large = CpuFrame {
        width: 16_384,
        height: 16_384,
        format: PixelFormat::Rgba16Float,
        color: None,
        sequence: 1,
        timestamp_ns: 1,
        bytes: vec![],
        planes: vec![],
    };
    assert!(Sample::sample_cpu(&too_large, &mut out, 1).is_err());
    assert!(Sample::sample_cpu(&too_large, &mut out, 2).is_err());
}

fn info() -> StreamInfo {
    StreamInfo {
        session_id: 3,
        generation: 4,
        app_id: 1,
        resuming: true,
        width: 5,
        height: 3,
        fps: 60,
        bitrate_bps: 7_000_000,
        codec: Codec::H264,
        bit_depth: BitDepth::Eight,
        chroma: Chroma::Yuv420,
        hdr_requested: false,
        audio: true,
        audio_duration_ms: 5,
        controller: false,
        haptics_pcm: false,
    }
}

#[test]
fn validate_source_size_and_receipt_before_reusing_a_channel() {
    let sample = Sample {
        sequence: 17,
        timestamp_ns: 0,
        layout: Layout::Opus,
    };
    let mut bytes = vec![];
    let mut channel = Channel::open(PROTOCOL, &mut bytes, Source::Opus, info()).unwrap();
    assert!(channel.deliver(sample, &[]).is_err());
    assert!(channel.deliver(sample, &[1, 2]).is_err()); // no receipt
    for source in [Source::RawVideo, Source::CodedVideo] {
        assert!(
            serve(
                source,
                bytes.as_slice(),
                io::sink(),
                |_, _, _| unreachable!()
            )
            .is_err()
        );
    }
    assert!(
        serve(
            Source::Opus,
            &bytes[..bytes.len() - 1],
            io::sink(),
            |_, _, _| unreachable!()
        )
        .is_err()
    );
    let mut reply = vec![];
    serve(
        Source::Opus,
        bytes.as_slice(),
        &mut reply,
        |stream, incoming, body| {
            assert_eq!(*stream, info());
            assert_eq!(incoming.sequence, 17);
            assert_eq!(body, [1, 2]);
            Receipt::Degraded
        },
    )
    .unwrap();
    let mut accepted = Channel::open(reply.as_slice(), io::sink(), Source::Opus, info()).unwrap();
    assert_eq!(
        accepted.deliver(sample, &[1, 2]).unwrap(),
        Receipt::Degraded
    );
    reply[PROTOCOL.len()] += 1;
    let mut stale = Channel::open(reply.as_slice(), io::sink(), Source::Opus, info()).unwrap();
    assert!(stale.deliver(sample, &[1, 2]).is_err());
    assert!(
        sample
            .check(Source::Opus, Source::Opus.limit() + 1)
            .is_err()
    );
    assert!(sample.check(Source::CodedVideo, 2).is_err());
    let huge = Sample {
        layout: Layout::Cpu {
            width: u32::MAX,
            height: u32::MAX,
            format: PixelFormat::Rgba16Float,
        },
        ..sample
    };
    assert!(huge.planes().is_err());
    let no_audio = StreamInfo {
        audio: false,
        ..info()
    };
    assert!(Channel::open(PROTOCOL, io::sink(), Source::Opus, no_audio).is_err());
}
