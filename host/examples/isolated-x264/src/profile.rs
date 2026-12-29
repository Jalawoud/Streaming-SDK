// Shared by the direct reference executable and the Linux host fixture.
// Both time an owned RGBA submission through receipt of its access unit.
// Frame generation and result recording are outside the timed interval.
use std::{io, time::Instant};
use streaming_host_sdk::encoder::*;

pub(super) const WARMUP: usize = 16;
pub(super) const SAMPLES: usize = 240;

pub(super) fn settings() -> EncoderConfig {
    EncoderConfig::new(
        Codec::H264,
        1280,
        720,
        FrameRate {
            numerator: 60,
            denominator: 1,
        },
        6_000_000,
        FrameKind::Cpu(PixelFormat::Rgba8),
    )
}

pub(super) fn measure(
    encoder: &mut dyn EncoderSession,
    mut record: impl FnMut(u64, AccessUnit) -> io::Result<()>,
) -> io::Result<()> {
    let format = settings();
    let (width, height) = (format.width, format.height);
    let mut image = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            image.extend_from_slice(&[
                (x * 255 / width) as u8,
                (y * 255 / height) as u8,
                ((x ^ y) >> 3) as u8,
                255,
            ]);
        }
    }
    for index in 0..WARMUP + SAMPLES {
        let sequence = index as u64 + 1;
        let timestamp_ns = sequence * 1_000_000_000 / 60;
        let mut bytes = image.clone();
        let left = (index * 7) % (width as usize - 128);
        for y in 200..264 {
            let start = (y * width as usize + left) * 4;
            bytes[start..start + 128 * 4].fill(255);
        }
        let input = EncoderFrame::Cpu(CpuFrame {
            width,
            height,
            format: PixelFormat::Rgba8,
            color: None,
            sequence,
            timestamp_ns,
            bytes,
            planes: vec![CpuPlane {
                offset: 0,
                stride: width as usize * 4,
            }],
        });
        let start = Instant::now();
        let accepted = encoder.submit(input).map_err(io::Error::other)?;
        if !matches!(accepted, SubmitResult::Accepted) {
            return Err(io::Error::other("unexpected backpressure"));
        }
        let packet = encoder
            .poll()
            .map_err(io::Error::other)?
            .ok_or_else(|| io::Error::other("expected immediate output"))?;
        let elapsed = start.elapsed().as_nanos() as u64;
        if packet.bytes.is_empty()
            || packet.sequence != sequence
            || packet.timestamp_ns != timestamp_ns
            || sequence == 1 && !packet.keyframe
        {
            return Err(io::Error::other("wrong measurement picture"));
        }
        record(elapsed, packet)?;
    }
    Ok(())
}
