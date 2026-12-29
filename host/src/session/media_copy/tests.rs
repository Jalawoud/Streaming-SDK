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
