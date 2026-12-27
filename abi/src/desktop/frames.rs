//! Resource names are resolved once on the endpoint owner thread before a
//! capture worker starts. Each decoded picture retains just its own leases.
use super::*;
use crate::common::{Resource, resource};
use host::{lifecycle::ProviderContext, stream::VideoProvider};
use services::stream_layers::{VideoLayer, capture_frame};
use std::{cell::Cell, collections::BTreeMap, thread};

mod cadence;

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Capture {
    resources: BTreeMap<String, String>,
    startup_ms: Option<u64>,
    init: bool,
    reported: bool,
    sequence_offset: Option<u64>,
    map: bool,
    peer_clock: bool,
    peer_retain: bool,
}
struct Capturer {
    source: Source,
    resources: BTreeMap<String, Resource>,
    init: bool,
    reported: bool,
}
impl Capturer {
    fn bind(source: Source, config: &Capture) -> Result<Self> {
        let resources = config
            .resources
            .iter()
            .map(|(name, kind)| {
                // The allowlist is independent of resource slots for every other
                // endpoint operation, even if the caller reuses their names.
                if !matches!(
                    kind.as_str(),
                    "d3d11.texture" | "d3d11.fence" | "cv.pixel_buffer"
                ) {
                    return Err(Error::invalid("unknown capture resource kind"));
                }
                Ok((name.clone(), resource(name, kind)?))
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            source,
            resources,
            init: config.init,
            reported: config.reported,
        })
    }
    fn start(self, ctx: Option<ProviderContext>) -> ProviderResult<Self> {
        if self.init {
            if let Some(ctx) = ctx {
                context::run_named(&self.source.0, "desktop.capture.init", &[], &ctx)?;
            } else {
                self.source.0.invoke("desktop.capture.init", &[])?;
            }
        }
        Ok(self)
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    #[serde(default)]
    decision: Decision,
    #[serde(default)]
    failed: bool,
}
impl Capturer {
    fn picture(&self, bytes: &[u8]) -> Result<Option<EncoderFrame>> {
        if bytes.is_empty() {
            return Ok(None);
        }
        Self::decode(bytes, &self.resources).map(Some)
    }
    fn decode(bytes: &[u8], resources: &BTreeMap<String, Resource>) -> Result<EncoderFrame> {
        media::decode_frame_with(bytes, |name, kind| {
            resources
                .get(name)
                .filter(|r| r.kind() == kind)
                .cloned()
                .ok_or_else(|| Error::invalid("capture resource was not granted"))
        })
    }
    fn reported(&self, bytes: &[u8], d: &mut Decision) -> ProviderResult<Option<EncoderFrame>> {
        let end = bytes
            .iter()
            .take(8193)
            .position(|b| *b == b'\n')
            .ok_or("missing desktop capture report")?;
        let report: Report = parse(&bytes[..end]).map_err(|_| "invalid desktop capture report")?;
        *d = report.decision;
        if let Some(w) = d.explanation()
            && d.validate().is_ok()
        {
            let _ = logger().record_warning(w.clone());
        }
        if report.failed {
            return Err("desktop source could not produce a picture".into());
        }
        self.picture(&bytes[end + 1..])
            .map_err(|_| "invalid desktop picture".into())
    }
}
impl CaptureProvider for Capturer {
    type Frame = EncoderFrame;
    fn capture(&mut self, d: &mut Decision) -> ProviderResult<Option<EncoderFrame>> {
        let bytes = self.source.0.invoke("desktop.capture", &[]);
        if self.reported
            && let Ok(data) = &bytes
        {
            return self.reported(data, d);
        }
        let result = bytes.and_then(|b| self.picture(&b));
        self.source.complete("capture.frame", d, result)
    }
    fn cleanup(&mut self) -> host::lifecycle::CleanupResult {
        self.source.cleanup_for("desktop.capture.cleanup")
    }
}

// The SDK map closure is infallible. Keep the foreign conversion inside
// the same worker, just before handoff, so a malformed replacement fails
// its own capture receipt without forwarding an unconverted picture.
struct Mapper {
    source: Source,
    resources: BTreeMap<String, Resource>,
}
struct Mapped<C>(C, Option<Mapper>);

impl<C: CaptureProvider<Frame = EncoderFrame>> CaptureProvider for Mapped<C> {
    type Frame = EncoderFrame;
    fn capture(&mut self, d: &mut Decision) -> ProviderResult<Option<EncoderFrame>> {
        let frame = self.0.capture(d)?;
        let (Some(mapper), Some(f)) = (&self.1, frame.as_ref()) else {
            return Ok(frame);
        };
        let result =
            media::invoke_frame(&mapper.source.0, "desktop.capture.map", f).and_then(|b| {
                match b.as_slice() {
                    [1] => Ok(frame),
                    [2, bytes @ ..] => Capturer::decode(bytes, &mapper.resources).map(Some),
                    _ => Err(Error::invalid("invalid desktop frame mapping")),
                }
            });
        match result {
            Ok(mapped) => Ok(mapped),
            Err(e) => mapper.source.complete("capture.frame", d, Err(e)),
        }
    }
    fn cleanup(&mut self) -> host::lifecycle::CleanupResult {
        self.0.cleanup()
    }
}

fn offset(mut frame: EncoderFrame, n: u64) -> EncoderFrame {
    let next = frame.sequence().wrapping_add(n);
    match &mut frame {
        EncoderFrame::Cpu(f) => f.sequence = next,
        EncoderFrame::Native(f) => f.sequence = next,
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        EncoderFrame::DmaBuf(f) => f.sequence = next,
    }
    frame
}
fn start<C: CaptureProvider<Frame = EncoderFrame> + 'static>(
    video: &VideoLayer<EncoderFrame, EncoderFrame>,
    config: &Capture,
    mapper: Option<Mapper>,
    init: impl FnOnce(Option<ProviderContext>) -> ProviderResult<C> + Send + 'static,
) -> Result<CaptureLayer<EncoderFrame>> {
    let init = move |ctx| init(ctx).map(|provider| Mapped(provider, mapper));
    let n = config.sequence_offset.unwrap_or_default();
    let map = move |f| offset(f, n);
    match config.startup_ms {
        Some(ms @ 1..=60000) => CaptureLayer::start_with_context_mapped_bounded(
            logger(),
            Some(Duration::from_millis(ms)),
            move |ctx| init(Some(ctx)),
            video,
            map,
        ),
        Some(_) => return Err(Error::invalid("invalid capture startup budget")),
        None if config.map || config.sequence_offset.is_some() => {
            CaptureLayer::start_with_context_mapped(
                logger(),
                move |ctx| init(Some(ctx)),
                video,
                map,
            )
        }
        None if config.init => {
            CaptureLayer::start_with_context(logger(), move |ctx| init(Some(ctx)), video)
        }
        None => CaptureLayer::start(move || init(None), video),
    }
    .map_err(layer)
}
impl Desktop {
    pub(super) fn start_capture(&mut self, input: &[u8]) -> Result<Vec<u8>> {
        if self.capture.is_some() {
            return Err(Error::invalid("capture already running"));
        }
        let options = if input.is_empty() {
            Capture::default()
        } else {
            parse(input)?
        };
        if self.repeat.is_none() && (options.peer_clock || options.peer_retain) {
            return Err(Error::invalid("cadence callbacks require repeat_ns"));
        }
        let source = Capturer::bind(self.source()?, &options)?;
        let mapper = options.map.then(|| Mapper {
            source: source.source.clone(),
            resources: source.resources.clone(),
        });
        let video = self.input.input();
        self.capture = Some(match self.repeat {
            Some(interval) => {
                let now = cadence::clock_for(options.peer_clock.then(|| source.source.0.clone()));
                let keep = cadence::retainer(options.peer_retain.then(|| Mapper {
                    source: source.source.clone(),
                    resources: source.resources.clone(),
                }));
                start(video, &options, mapper, move |ctx| {
                    Ok(CadencedCapture::new(
                        source.start(ctx)?,
                        interval,
                        now,
                        keep,
                    ))
                })?
            }
            None => start(video, &options, mapper, move |ctx| source.start(ctx))?,
        });
        json(())
    }
    pub(super) fn sample(&mut self, input: &[u8]) -> Result<Vec<u8>> {
        if self.capture.is_some() || self.frame.is_some() || self.pending.is_some() {
            return Err(Error::invalid("desktop busy"));
        }
        let options = if input.is_empty() {
            Capture::default()
        } else {
            parse(input)?
        };
        if options.map
            || options.peer_clock
            || options.peer_retain
            || options.startup_ms.is_some()
            || options.sequence_offset.is_some()
        {
            return Err(Error::invalid("worker options on synchronous sample"));
        }
        let mut capture = Capturer::bind(self.source()?, &options)?
            .start(None)
            .map_err(|_| Error::failed("capture startup failed"))?;
        let f = capture_frame(&logger(), &mut capture);
        capture
            .cleanup()
            .map_err(|_| Error::failed("capture cleanup failed"))?;
        let f = f.map_err(|_| Error::failed("capture failed"))?;
        let f = match f {
            Some(f) => self
                .input
                .input()
                .encode(f)
                .map_err(layer)?
                .wait_timeout(self.timeout)
                .map_err(layer)?,
            None => None,
        };
        self.stage(f)
    }
    pub(super) fn first(&self, deadline: Instant, custom: bool) -> Result<EncoderFrame> {
        let source = custom.then(|| self.source()).transpose()?;
        let failure = Cell::new(false);
        let frame = DesktopSession::first_frame(
            self.capture()?,
            deadline,
            || failure.get() || self.cancelled(),
            |f| {
                let Some(source) = &source else { return true };
                match media::invoke_frame(&source.0, "desktop.accept", f) {
                    Ok(b) if b == [1] => true,
                    Ok(b) if b == [0] => false,
                    _ => {
                        failure.set(true);
                        false
                    }
                }
            },
        );
        if failure.get() {
            return Err(Error::failed("invalid acceptance callback"));
        }
        frame.map_err(layer)
    }
    pub(super) fn cancelled(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
            || self.watch_stop
                && !matches!(self.peer.as_ref().map(|p|p.invoke("desktop.cancelled",&[])),Some(Ok(v)) if v==[0])
    }
    pub(super) fn qualify_custom(&mut self, deadline: Instant) -> Result<Vec<u8>> {
        let peer = self.source()?.0;
        self.capture()?;
        self.encoder()?;
        if self.cancelled() {
            return Err(Error::failed("qualification cancelled"));
        }
        let frame = self.frame()?;
        let encoder = self.encoder()?;
        let units = desktop_session::qualify_with(
            self.capture()?,
            encoder,
            frame,
            deadline,
            || self.cancelled(),
            |f| {
                let reply = media::invoke_frame(&peer, "desktop.enqueue", &f)
                    .map_err(|_| LayerError::Unavailable("desktop.enqueue"))?;
                let f = match reply.as_slice() {
                    [0] => return Ok(None),
                    [1] => f,
                    [2, bytes @ ..] => media::decode_frame(bytes)
                        .map_err(|_| LayerError::Unavailable("replacement frame"))?,
                    _ => return Err(LayerError::Unavailable("desktop.enqueue")),
                };
                if self.cancelled() {
                    return Err(LayerError::Interrupted);
                }
                desktop_session::submit(encoder, f, deadline).map(Some)
            },
        )
        .map_err(Error::failed)?;
        batch(units)
    }
    pub(super) fn stage_async(&mut self, input: &[u8], wake: bool) -> Result<Vec<u8>> {
        let f = media::decode_frame(input)?;
        let video = self.input.input();
        let reply = if wake {
            video.try_encode_and_wake(f, &thread::current())
        } else {
            video.try_encode(f)
        };
        self.pending = Some(reply.map_err(|(e, _)| layer(e))?);
        self.wake = wake;
        json(())
    }
}
pub(super) fn pending_wait(
    request: Pending<Option<EncoderFrame>>,
    deadline: Instant,
) -> Result<Option<EncoderFrame>> {
    loop {
        if let Some(answer) = request.try_wait() {
            return answer.map_err(layer);
        }
        let budget = deadline.saturating_duration_since(Instant::now());
        if budget.is_zero() {
            return Err(layer(LayerError::TimedOut("desktop.wait")));
        }
        thread::park_timeout(budget)
    }
}

impl VideoProvider<EncoderFrame> for Source {
    type Output = Vec<u8>;
    fn encode(&mut self, f: EncoderFrame, d: &mut Decision) -> ProviderResult<Option<Vec<u8>>> {
        let r = media::invoke_frame(&self.0, "desktop.video.encode", &f)
            .map(|b| (!b.is_empty()).then_some(b));
        self.complete("video.encode", d, r)
    }
    fn cleanup(&mut self) -> host::lifecycle::CleanupResult {
        self.cleanup_for("desktop.video.cleanup")
    }
}
#[derive(Default)]
pub(super) struct Video(Option<VideoLayer<EncoderFrame, Vec<u8>>>);
impl Video {
    pub(super) fn call(
        &mut self,
        source: Source,
        method: &str,
        input: &[u8],
        deadline: Instant,
    ) -> Result<Vec<u8>> {
        match method {
            "video.start" if self.0.is_none() => {
                self.0 = Some(VideoLayer::start(move || Ok(source)).map_err(layer)?)
            }
            "video.init" if self.0.is_none() => {
                self.0 = Some(
                    VideoLayer::start_with_context(logger(), move |ctx| {
                        context::run_named(&source.0, "desktop.video.init", &[], &ctx)?;
                        if ctx.cancellation().is_cancelled() {
                            return Err("video cancelled".into());
                        }
                        Ok(source)
                    })
                    .map_err(layer)?,
                )
            }
            "video.start" | "video.init" => return Err(Error::invalid("video already running")),
            "video.encode" => {
                let f = media::decode_frame(input)?;
                let video = self
                    .0
                    .as_ref()
                    .ok_or_else(|| Error::invalid("start video first"))?;
                let pending = video.try_encode(f).map_err(|(e, _)| layer(e))?;
                return Ok(pending
                    .wait_timeout(deadline.saturating_duration_since(Instant::now()))
                    .map_err(layer)?
                    .unwrap_or_default());
            }
            "video.close" => self.0 = None,
            _ => return Err(Error::unsupported()),
        }
        json(())
    }
}

#[cfg(test)]
pub(super) fn reported_fixture(peer: Peer) -> impl CaptureProvider<Frame = EncoderFrame> {
    Capturer::bind(
        Source(peer, false),
        &Capture {
            reported: true,
            ..Capture::default()
        },
    )
    .unwrap()
}
