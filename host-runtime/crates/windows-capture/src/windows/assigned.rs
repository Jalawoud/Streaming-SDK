//! Desktop-session side of an isolated capture assignment. Never follow a desktop switch.
use super::{CaptureOutput, WindowsCapture, desktop};
use streaming_host_sdk::{
    encoder::{EncoderFrame, PixelFormat},
    isolated::{Format, Layout, Picture, Stamp},
    lifecycle::{CleanupResult, ProviderContext},
    logging::{FailureAction, Logger, Warning},
    outcome::Decision,
    stream::{CaptureProvider, ProviderResult},
};

/// Create inside the approved user's interactive session. The signed worker
/// receives copies from this output, never a monitor handle or desktop token.
pub struct DesktopPictures {
    capture: WindowsCapture,
    layout: Layout,
    log: Logger,
}

fn available() -> bool {
    let state = desktop::observe();
    state.secure == Some(false) && state.saver != Some(true)
}

fn unavailable(log: &Logger) -> Decision {
    Decision::explained(
        log,
        Warning::new(
            "Desktop pixels unavailable",
            "The session needs an unlocked user desktop and a matching BGRA frame",
            "No pixels are shared. Reopen capture on the approved desktop.",
        )
        .for_operation("capture.desktop", FailureAction::FailOperation),
    )
}

impl DesktopPictures {
    /// Pass the GPU ID from the reviewed deployment, or None for CPU-only
    /// observers. Re-resolve the pinned monitor in this session before capture.
    pub fn open(
        output: &CaptureOutput,
        layout: Layout,
        approved_gpu: Option<&str>,
        ctx: &ProviderContext,
    ) -> ProviderResult<Self> {
        if layout.format != Format::Bgra8 || layout.size().is_err() || !available() {
            let _ = unavailable(ctx.logger());
            return Err("interactive desktop or picture layout unavailable".into());
        }
        if let Some(id) = approved_gpu
            && output.native_adapter().as_deref().ok() != Some(id)
        {
            let _ = ctx.logger().log_warning(
                "Desktop GPU assignment changed",
                "The pinned monitor does not resolve to the reviewed adapter",
                "No pixels are shared. Review the current output and GPU assignment.",
            );
            return Err("desktop adapter mismatch".into());
        }
        let capture = WindowsCapture::open_pinned_scaled(output, layout.width, layout.height, ctx)?;
        Ok(Self {
            capture,
            layout,
            log: ctx.logger().clone(),
        })
    }
}
impl CaptureProvider for DesktopPictures {
    type Frame = Picture;
    fn capture(&mut self, d: &mut Decision) -> ProviderResult<Option<Picture>> {
        if available() {
            match self.capture.capture(d)? {
                None => return Ok(None),
                Some(EncoderFrame::Cpu(frame))
                    if frame.format == PixelFormat::Bgra8
                        && (frame.width, frame.height)
                            == (self.layout.width, self.layout.height)
                        && frame.validate().is_ok()
                        && available() =>
                {
                    let plane = &frame.planes[0];
                    let width = frame.width as usize * 4;
                    let mut pixels = Vec::with_capacity(width * frame.height as usize);
                    for row in frame.bytes[plane.offset..]
                        .chunks(plane.stride)
                        .take(frame.height as usize)
                    {
                        pixels.extend_from_slice(&row[..width]);
                    }
                    return Ok(Some(Picture {
                        layout: self.layout,
                        stamp: Stamp {
                            sequence: frame.sequence,
                            timestamp_ns: frame.timestamp_ns,
                        },
                        pixels,
                    }));
                }
                _ => {}
            }
        }
        *d = unavailable(&self.log);
        Err("cannot share desktop picture".into())
    }
    fn cleanup(&mut self) -> CleanupResult {
        self.capture.cleanup()
    }
}
