//! The trusted provider sees local frames. No device, desktop or plugin IPC is used.
use super::*;
use streaming_host_sdk::{
    encoder::{CpuFrame, CpuPlane, EncoderFrame, PixelFormat},
    stream::frame_observation,
};

const SEQUENCE: u64 = 41;
const STAMP: u64 = SEQUENCE * 16_666_667;

fn picture(red: u8, green: u8) -> Vec<u8> {
    [red, green, 71, 255].repeat(320 * 180)
}

fn cpu(bytes: Vec<u8>) -> EncoderFrame {
    EncoderFrame::Cpu(CpuFrame {
        width: 320,
        height: 180,
        format: PixelFormat::Rgba8,
        color: None,
        sequence: SEQUENCE,
        timestamp_ns: STAMP,
        bytes,
        planes: vec![CpuPlane {
            offset: 0,
            stride: 1280,
        }],
    })
}

fn rgba(frame: &mut EncoderFrame) -> &mut Vec<u8> {
    let EncoderFrame::Cpu(frame) = frame else {
        panic!("expected generated CPU frame")
    };
    assert_eq!(
        (frame.width, frame.height, frame.format),
        (320, 180, PixelFormat::Rgba8)
    );
    assert_eq!((frame.sequence, frame.timestamp_ns), (SEQUENCE, STAMP));
    assert_eq!((frame.planes[0].offset, frame.planes[0].stride), (0, 1280));
    &mut frame.bytes
}

#[cfg(target_os = "linux")]
mod source {
    use super::*;
    use rustix::fs::{MemfdFlags, memfd_create};
    use std::{fs::File, os::unix::fs::FileExt};
    use streaming_host_sdk::stream::dmabuf::{DmaBufFrame, DmaBufPlane, FrameColor};

    // A real, process-local byte plane for the trusted callback, never imported
    // into a GPU or sent to a worker as a DMA-BUF.
    pub(super) fn frame(bytes: Vec<u8>) -> CaptureFrame {
        let file = File::from(memfd_create(c"test-rgba", MemfdFlags::CLOEXEC).unwrap());
        file.write_all_at(&bytes, 0).unwrap();
        DmaBufFrame {
            width: 320,
            height: 180,
            fourcc: u32::from_le_bytes(*b"AB24"),
            modifier: 0,
            sequence: SEQUENCE,
            timestamp_ns: STAMP,
            color: FrameColor::Srgb,
            gamma_lut: None,
            planes: vec![DmaBufPlane {
                dma_buf: file.into(),
                acquire_fence: None,
                pitch: 1280,
                offset: 0,
            }],
        }
    }

    pub(super) fn bytes(frame: CaptureFrame) -> Vec<u8> {
        assert_eq!((frame.width, frame.height), (320, 180));
        assert_eq!((frame.sequence, frame.timestamp_ns), (SEQUENCE, STAMP));
        assert_eq!(frame.planes.len(), 1);
        let plane = frame.planes.into_iter().next().unwrap();
        assert_eq!((plane.offset, plane.pitch), (0, 1280));
        let mut bytes = vec![0; 320 * 180 * 4];
        File::from(plane.dma_buf)
            .read_exact_at(&mut bytes, 0)
            .unwrap();
        bytes
    }
}

#[cfg(not(target_os = "linux"))]
mod source {
    use super::*;
    pub(super) fn frame(bytes: Vec<u8>) -> CaptureFrame {
        cpu(bytes)
    }

    pub(super) fn bytes(mut frame: CaptureFrame) -> Vec<u8> {
        std::mem::take(rgba(&mut frame))
    }
}

pub(super) fn edit_capture(frame: CaptureFrame) -> CaptureFrame {
    let mut bytes = source::bytes(frame);
    for pixel in bytes.as_chunks_mut::<4>().0 {
        pixel[0] += 63;
    }
    source::frame(bytes)
}

pub(super) fn edit_encoder_input(frame: &mut EncoderFrame) {
    for pixel in rgba(frame).as_chunks_mut::<4>().0 {
        pixel[1] += 47;
    }
}

fn capture(hooks: &mut CaptureHooks<CaptureFrame>) -> Vec<u8> {
    let mut decision = Decision::default();
    let frame = hooks
        .run((), &mut decision, frame_observation, |(), d| {
            d.fulfill(Ok(Some(source::frame(picture(32, 48)))))
        })
        .unwrap()
        .unwrap();
    assert_eq!(decision, Decision::fulfilled());
    source::bytes(frame)
}

fn submitted(hooks: &mut EncoderHooks, pixels: Vec<u8>) -> Vec<u8> {
    let mut decision = Decision::default();
    let mut seen = None;
    let output = hooks
        .run(
            cpu(pixels),
            &mut decision,
            frame_observation,
            |mut frame, d| {
                seen = Some(std::mem::take(rgba(&mut frame)));
                d.fulfill(Ok(None))
            },
        )
        .unwrap();
    assert!(output.is_none());
    assert_eq!(decision, Decision::fulfilled());
    seen.unwrap()
}

pub(super) fn check_layers(bindings: &Bindings, ctx: &ProviderContext, layers: u8) {
    let pixels = capture(&mut bindings.capture(ctx));
    let red = 32 + layers * 63;
    assert!(pixels == picture(red, 48));
    let at_encoder = submitted(&mut bindings.encoder(ctx), pixels);
    assert!(at_encoder == picture(red, 48 + layers * 47));
}

#[cfg(target_os = "linux")]
fn verify_decoded_pixels(bytes: &[u8], rgb: [u8; 3]) {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    let mut decoder = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-xerror",
            "-f",
            "h264",
            "-i",
            "pipe:0",
            "-frames:v",
            "1",
            "-pix_fmt",
            "rgb24",
            "-f",
            "rawvideo",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    decoder.stdin.take().unwrap().write_all(bytes).unwrap();
    let decoded = decoder.wait_with_output().unwrap();
    assert!(decoded.status.success());
    assert_eq!(decoded.stdout.len(), 320 * 180 * 3);
    for pixel in decoded.stdout.as_chunks::<3>().0 {
        assert!(
            pixel
                .iter()
                .zip(rgb)
                .all(|(v, target)| v.abs_diff(target) <= 6),
            "expected {rgb:?}, got {pixel:?}"
        );
    }
    println!("Decoded all 57,600 H.264 pixels within six levels of {rgb:?}");
}

#[test]
#[ignore = "requires the software H.264 encoder and, on Linux, ffmpeg"]
fn trusted_capture_and_encoder_change_real_keyframes_until_revoked() {
    use std::num::NonZeroUsize;
    use streaming_host_services::{MemoryAuditRecorder, NetworkHost, StderrEmergencyLog};
    let (_database, pairing) = crate::tests::moonlight_pairing_fixture();
    let capture_grant = Callbacks::new("test.capture", &[Callback::Capture]).unwrap();
    let encoder_grant = Callbacks::new("test.encoder", &[Callback::Encoder]).unwrap();
    let order = Arc::new(Mutex::new(Vec::new()));
    let pairing = Arc::into_inner(pairing)
        .unwrap()
        .with_mediated_stream_hooks(Native(order.clone(), "capture"), capture_grant.clone())
        .with_mediated_stream_hooks(Native(order, "encoder"), encoder_grant.clone());
    let mut config = config();
    config.mode = Mode::parse("320x180x60").unwrap();
    let (bindings, _watch) = pairing.extensions.begin(
        config,
        &settings(),
        42,
        None,
        Instant::now() + Duration::from_secs(2),
    );
    let scope = ProviderScope::new(Logger::stderr("trusted-video"));
    let ctx = scope.context();
    let mut source = bindings.capture(&ctx);
    let mut encoder = bindings.encoder(&ctx);
    let network = NetworkHost::new(
        Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap())),
        Arc::new(StderrEmergencyLog),
    );
    let encode = |hooks: Bindings, bytes: Vec<u8>| {
        let mut units =
            frame_plan::encode_sample(hooks, &network, SEQUENCE - 1, || bytes.clone()).unwrap();
        let first = units.remove(0);
        assert!(first.keyframe && !first.bytes.is_empty());
        assert_eq!((first.sequence, first.timestamp_ns), (SEQUENCE, STAMP));
        first.bytes
    };
    let mut previous = None;
    for (red, green, revoke) in [
        (95, 95, Some(&capture_grant)),
        (32, 95, Some(&encoder_grant)),
        (32, 48, None),
    ] {
        // First check the two already-installed groups, then a reopened encoder.
        let pixels = capture(&mut source);
        assert!(pixels == picture(red, 48));
        assert!(submitted(&mut encoder, pixels.clone()) == picture(red, green));
        let coded = encode(bindings.clone(), pixels);
        assert!(coded == encode(Bindings::default(), picture(red, green)));
        assert!(previous.as_ref() != Some(&coded));
        #[cfg(target_os = "linux")]
        verify_decoded_pixels(&coded, [red, green, 71]);
        println!(
            "Trusted capture R={red}, encoder G={green}, H.264 matched {} reference bytes",
            coded.len()
        );
        previous = Some(coded);
        if let Some(grant) = revoke {
            grant.revoke();
        }
    }
}
