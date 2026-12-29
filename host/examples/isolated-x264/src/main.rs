//! A separately buildable CPU-only provider. x264 and all its pointers stay
//! inside one worker, with at most one coded picture pending.
use std::{
    ffi::c_void,
    io::{self, Write},
    ptr::NonNull,
};
use streaming_host_sdk::{
    encoder::*,
    lifecycle::ProviderContext,
    logging::{FailureAction, Logger},
    outcome::Decision,
    participation::Region,
    privileges::{EffectiveGrants, Level},
};

unsafe extern "C" {
    fn example_open(
        width: i32,
        height: i32,
        fps: u32,
        scale: u32,
        kbps: i32,
        slices: i32,
    ) -> *mut c_void;
    fn example_encode(
        handle: *mut c_void,
        src: *const u8,
        stride: usize,
        bgra: i32,
        force_idr: i32,
        regions: *const i32,
        count: usize,
        bytes: *mut *const u8,
        keyframe: *mut i32,
    ) -> i32;
    fn example_close(handle: *mut c_void);
}

struct Encoder {
    handle: NonNull<c_void>,
    width: u32,
    height: u32,
    input: FrameKind,
    keyframe: bool,
    output: Option<AccessUnit>,
    regions: Option<(u64, Vec<[i32; 5]>)>,
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: this session is the sole owner of a successful open.
        unsafe { example_close(self.handle.as_ptr()) };
        #[cfg(all(target_os = "linux", feature = "profile"))]
        {
            use nix::sys::{
                resource::{UsageWho, getrusage},
                time::TimeValLike,
            };
            // A PID namespace can hide child costs from the launcher's
            // account. Report this fixture's own figures as a diagnostic.
            // No frame data, identities or additional permissions are needed.
            if let Ok(usage) = getrusage(UsageWho::RUSAGE_SELF) {
                let cpu =
                    usage.user_time().num_microseconds() + usage.system_time().num_microseconds();
                let _ = streaming_host_sdk::logging::worker::logger().info(format!(
                    "CPU_ENCODER_SELF cpu_us={cpu} peak_kib={}",
                    usage.max_rss()
                ));
            }
        }
    }
}

impl Encoder {
    fn new(name: &str, config: &EncoderConfig) -> EncoderResult<Self> {
        config.validate()?;
        let fps = config.frame_rate;
        if name != "x264"
            || config.codec != Codec::H264
            || config.bit_depth != BitDepth::Eight
            || config.chroma != Chroma::Yuv420
            || config.color != ColorInfo::default()
            || !matches!(
                config.input,
                FrameKind::Cpu(PixelFormat::Bgra8 | PixelFormat::Rgba8)
            )
            || !(16..=1920).contains(&config.width)
            || !(16..=1080).contains(&config.height)
            || !config.width.is_multiple_of(2)
            || !config.height.is_multiple_of(2)
            || fps.numerator > 240000
            || fps.denominator > 10000
            || fps.numerator > 120 * fps.denominator
            || fps.numerator < fps.denominator
            || !(100_000..=100_000_000).contains(&config.bitrate_bps)
            || config.intra_refresh
            || config.slices_per_frame > 16
        {
            return Err(EncoderError::new(
                EncoderErrorKind::Unsupported,
                "This provider accepts even-size 8-bit BT.709 SDR CPU frames up to 1080p120",
            ));
        }
        // SAFETY: all signed dimensions and scalar inputs have bounded ranges.
        let handle = NonNull::new(unsafe {
            example_open(
                config.width as i32,
                config.height as i32,
                fps.numerator,
                fps.denominator,
                (config.bitrate_bps / 1000) as i32,
                config.slices_per_frame.into(),
            )
        })
        .ok_or_else(|| {
            EncoderError::new(
                EncoderErrorKind::Unavailable,
                "x264 could not initialize a zero-delay session",
            )
        })?;
        Ok(Self {
            handle,
            width: config.width,
            height: config.height,
            input: config.input,
            keyframe: true,
            output: None,
            regions: None,
        })
    }

    fn encode(&mut self, frame: &EncoderFrame) -> EncoderResult<AccessUnit> {
        frame.validate()?;
        if frame.kind() != self.input
            || frame.dimensions() != (self.width, self.height)
            || frame.color().is_some_and(|color| {
                color.range != ColorRange::Full
                    || !matches!(color.space, ColorSpace::Srgb | ColorSpace::Bt709)
                    || color.hdr.is_some()
            })
        {
            return Err(EncoderError::new(
                EncoderErrorKind::InvalidInput,
                "The capture format or dimensions changed",
            ));
        }
        let EncoderFrame::Cpu(frame) = frame else {
            unreachable!()
        };
        let regions = self
            .regions
            .take()
            .filter(|(seq, _)| *seq == frame.sequence)
            .map(|(_, data)| data)
            .unwrap_or_default();
        let plane = &frame.planes[0];
        let mut packet = std::ptr::null();
        let mut idr = 0;
        // SAFETY: frame.validate checked the entire plane extent. new() fixed
        // geometry and format. The region records are contiguous arrays of five
        // 32-bit words. The codec borrows neither input beyond this call.
        let n = unsafe {
            example_encode(
                self.handle.as_ptr(),
                frame.bytes[plane.offset..].as_ptr(),
                plane.stride,
                i32::from(frame.format == PixelFormat::Bgra8),
                self.keyframe.into(),
                regions.as_ptr().cast(),
                regions.len(),
                &mut packet,
                &mut idr,
            )
        };
        if !(1..=16 * 1024 * 1024).contains(&n) || packet.is_null() || (self.keyframe && idr == 0) {
            return Err(EncoderError::new(
                EncoderErrorKind::Failed,
                "x264 did not produce the expected access unit",
            ));
        }
        self.keyframe = false;
        // SAFETY: x264 returns one continuous access unit valid until the next
        // encode call. Copy the returned length before changing the session.
        let bytes = unsafe { std::slice::from_raw_parts(packet, n as usize) }.to_vec();
        Ok(AccessUnit {
            bytes,
            sequence: frame.sequence,
            timestamp_ns: frame.timestamp_ns,
            keyframe: idr != 0,
            after_reference_invalidation: false,
            pyrowave: None,
        })
    }

    fn gradient(&self) -> EncoderFrame {
        let (width, height) = (self.width, self.height);
        let mut bytes = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                bytes.extend_from_slice(&[
                    (x * 255 / width) as u8,
                    (y * 255 / height) as u8,
                    96,
                    255,
                ]);
            }
        }
        let FrameKind::Cpu(format) = self.input else {
            unreachable!()
        };
        EncoderFrame::Cpu(CpuFrame {
            width,
            height,
            format,
            color: None,
            sequence: 1,
            timestamp_ns: 16_666_667,
            bytes,
            planes: vec![CpuPlane {
                offset: 0,
                stride: width as usize * 4,
            }],
        })
    }
}

impl EncoderSession for Encoder {
    fn set_regions(&mut self, sequence: u64, regions: &[Region]) {
        let checked = regions
            .iter()
            .filter(|r| r.fits(self.width, self.height))
            .take(16)
            .map(|r| {
                [
                    r.x as i32,
                    r.y as i32,
                    r.width as i32,
                    r.height as i32,
                    r.qp_delta.into(),
                ]
            })
            .collect();
        self.regions = Some((sequence, checked));
    }

    fn submit_reported(
        &mut self,
        frame: EncoderFrame,
        decision: &mut Decision,
    ) -> EncoderResult<SubmitResult> {
        if self.output.is_some() {
            return decision.fulfill(Ok(SubmitResult::Busy(frame)));
        }
        self.output = Some(self.encode(&frame).inspect_err(|error| {
            *decision = Decision::explained(
                &Logger::stderr("example.x264"),
                error.warning(
                    "encoder.submit",
                    FailureAction::FailOperation,
                    "Could not encode a CPU frame",
                    "The host can reassess compatible encoders.",
                ),
            );
        })?);
        decision.fulfill(Ok(SubmitResult::Accepted))
    }
    fn output_due(&mut self) -> EncoderResult<bool> {
        Ok(self.output.is_some())
    }
    fn poll(&mut self) -> EncoderResult<Option<AccessUnit>> {
        Ok(self.output.take())
    }
    fn control(&mut self, command: EncoderControl) -> EncoderResult<ControlResult> {
        Ok(match command {
            EncoderControl::RequestKeyframe => {
                self.keyframe = true;
                ControlResult::Applied
            }
            EncoderControl::SetBitrate(_) => ControlResult::Reopen,
            _ => ControlResult::Unsupported,
        })
    }
    fn drain(&mut self) -> EncoderResult<DrainResult> {
        Ok(self
            .output
            .take()
            .map_or(DrainResult::Complete, DrainResult::Output))
    }
}

pub(crate) struct CpuProvider;
impl EncoderProvider for CpuProvider {
    fn enumerate(&self) -> EncoderResult<Vec<EncoderCandidate>> {
        Ok(vec![EncoderCandidate {
            id: "x264".into(),
            name: "Example CPU x264".into(),
            hardware: false,
            codecs: vec![Codec::H264],
            inputs: vec![
                FrameKind::Cpu(PixelFormat::Bgra8),
                FrameKind::Cpu(PixelFormat::Rgba8),
            ],
        }])
    }

    fn probe(&self, name: &str, config: &EncoderConfig, _: &ProviderContext) -> EncoderResult<()> {
        let mut encoder = Encoder::new(name, config)?;
        encoder.encode(&encoder.gradient()).map(drop)
    }

    fn open(
        &self,
        name: &str,
        config: &EncoderConfig,
        _: &ProviderContext,
    ) -> EncoderResult<Box<dyn EncoderSession>> {
        Ok(Box::new(Encoder::new(name, config)?))
    }
}

#[cfg(feature = "profile")]
mod profile;

pub(crate) fn main() -> Result<(), Box<dyn std::error::Error>> {
    // This branch is for direct qualification of this trusted example only.
    // The SDK launcher never supplies an argument or runs a plugin natively.
    if let Some(mode) = std::env::args().nth(1) {
        #[cfg(feature = "profile")]
        if mode == "--reference-profile" {
            let mut session = Encoder::new("x264", &profile::settings())?;
            let mut output = io::BufWriter::new(io::stdout().lock());
            profile::measure(&mut session, |elapsed, packet| {
                output.write_all(&elapsed.to_le_bytes())?;
                output.write_all(&(packet.bytes.len() as u64).to_le_bytes())?;
                output.write_all(&packet.bytes)
            })?;
            output.flush()?;
            return Ok(());
        }
        if !matches!(mode.as_str(), "--reference" | "--reference-regions") {
            return Err("expected an SDK launch or a reference mode".into());
        }
        let config = EncoderConfig::new(
            Codec::H264,
            320,
            180,
            FrameRate {
                numerator: 60,
                denominator: 1,
            },
            6_000_000,
            FrameKind::Cpu(PixelFormat::Rgba8),
        );
        let mut encoder = Encoder::new("x264", &config)?;
        if mode == "--reference-regions" {
            encoder.set_regions(
                1,
                &[Region {
                    x: 0,
                    y: 0,
                    width: 160,
                    height: 90,
                    qp_delta: 10,
                }],
            );
        }
        let packet = encoder.encode(&encoder.gradient())?;
        io::stdout().write_all(&packet.bytes)?;
        return Ok(());
    }
    publish(CpuProvider)
}

pub(crate) fn publish(provider: impl EncoderProvider) -> Result<(), Box<dyn std::error::Error>> {
    let grant = EffectiveGrants::from_env()?.ok_or("missing activation")?;
    if grant.level() != Level::User
        || grant.operations().len() != 1
        || !grant.allows("streaming.worker", 1, "encoder")
    {
        return Err("expected the isolated CPU encoder role".into());
    }
    worker::publish(provider)?;
    Ok(())
}
