//! Explicit, read-only, synchronous observation of selected stream sources.
//! The provider owns all storage and synchronization. No frame, native
//! handle or packet may escape the callback. Like other native StreamHooks,
//! use only trusted code with bounded, nonblocking callbacks.

use super::{bindings, bounded, close, stream};
use bindings::{Diagnostic, Error, Host, Media, Outcome, Plane, RawFormat, Status, Stream};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};
use streaming_host_sdk::{
    audio::AudioHooks,
    encoder::{self, EncoderFrame, EncoderHooks, NativeFormat, NativeSync},
    lifecycle::{Cancellation, ProviderContext},
    logging::{FailureAction, Logger, Warning, worker_logger},
    session::{StreamHooks, StreamInfo},
};

const START_BUDGET: Duration = Duration::from_millis(250);
const RETIRE_BUDGET: Duration = Duration::from_millis(250);
type Instance = Arc<Mutex<Option<Host>>>;

/// A host-owned media grant. No source is selected by default. A factory
/// creates a fresh plugin instance for each enabled source on provider open
/// or reopen. Factories can run concurrently. Never reuse a session
/// listener's instance on a media thread.
///
/// ```no_run
/// use streaming_portable_session::{bindings::{Host, TrustedLibrary}, media::Observers};
/// let path = std::path::PathBuf::from("/opt/trusted/observer.so");
/// let observers = Observers::new(move || {
///     // SAFETY: this host protects and trusts the installed v1 implementation.
///     Host::load_trusted(unsafe { TrustedLibrary::new(&path) })
/// }).coded_video();
/// // Use pairing.with_stream_hooks(observers) in the host distribution.
/// ```
pub struct Observers {
    factory: Arc<dyn Fn() -> Result<Host, Error> + Send + Sync>,
    logger: Option<Logger>,
    raw: bool,
    coded: bool,
    audio: bool,
}

impl Observers {
    pub fn new(factory: impl Fn() -> Result<Host, Error> + Send + Sync + 'static) -> Self {
        Self {
            factory: Arc::new(factory),
            logger: None,
            raw: false,
            coded: false,
            audio: false,
        }
    }

    /// Supply a host-attributed logger for this plugin. By default each
    /// source forwards to its provider's logger. A bounded delivery queue
    /// keeps diagnostics independent from the media and cleanup callbacks.
    #[must_use]
    pub fn with_logger(mut self, logger: &Logger) -> Self {
        self.logger = Some(worker_logger(logger));
        self
    }

    /// Grant read access to encoder input, including its native surface.
    #[must_use]
    pub fn raw_video(mut self) -> Self {
        self.raw = true;
        self
    }

    /// Grant read access to coded video before packetization or encryption.
    /// The host must use the negotiated codec in StreamInfo for this encoder.
    #[must_use]
    pub fn coded_video(mut self) -> Self {
        self.coded = true;
        self
    }

    /// Grant read access to desktop Opus packets before transport.
    #[must_use]
    pub fn opus(mut self) -> Self {
        self.audio = true;
        self
    }

    fn begin(
        &self,
        granted: bool,
        operation: &'static str,
        ctx: &ProviderContext,
    ) -> Option<Opening> {
        if !granted {
            return None;
        }
        let logger = self
            .logger
            .clone()
            .unwrap_or_else(|| worker_logger(ctx.logger()));
        let cancel = ctx.cancellation();
        if cancel.is_cancelled() {
            disabled(&logger, operation, "The provider is already retiring", None);
            return None;
        }

        // Give each source its own owner before invoking any native code.
        // A stalled factory, rollback or destroy cannot block a sibling's
        // release or run a destructor on the provider thread.
        let deadline = Instant::now() + START_BUDGET;
        let factory = self.factory.clone();
        let owner_log = logger.clone();
        let (ready, startup) = mpsc::channel();
        let (release, retiring) = mpsc::channel();
        let owner = thread::Builder::new()
            .name("vibe-media-owner".into())
            .spawn(move || {
                if Instant::now() >= deadline {
                    return;
                }
                let host = match catch_unwind(AssertUnwindSafe(|| factory())) {
                    Ok(Ok(host)) => host,
                    Ok(Err(error)) => {
                        disabled(
                            &owner_log,
                            operation,
                            &error.diagnostic.reason,
                            error.diagnostic.audit_id,
                        );
                        let _ = ready.send(None);
                        return;
                    }
                    Err(_) => {
                        disabled(&owner_log, operation, "The observer factory panicked", None);
                        let _ = ready.send(None);
                        return;
                    }
                };
                let supported = host.capabilities().observe();
                let instance = Arc::new(Mutex::new(Some(host)));
                if !supported {
                    disabled(
                        &owner_log,
                        operation,
                        "The selected plugin has no media callback",
                        None,
                    );
                    let _ = ready.send(None);
                } else if Instant::now() < deadline {
                    let _ = ready.send(Some(instance.clone()));
                }
                drop(ready);
                // Rejection and startup timeout drop the release sender.
                // Roll back here even if the provider is long gone.
                let until = retiring
                    .recv()
                    .unwrap_or_else(|_| Instant::now() + RETIRE_BUDGET);
                retire(instance, owner_log, operation, until);
            });
        if owner.is_err() {
            disabled(
                &logger,
                operation,
                "Could not start the observer owner",
                None,
            );
            return None;
        }
        Some(Opening {
            startup,
            release,
            operation,
            logger,
            cancel,
            deadline,
        })
    }
}

struct Opening {
    startup: mpsc::Receiver<Option<Instance>>,
    release: mpsc::Sender<Instant>,
    operation: &'static str,
    logger: Logger,
    cancel: Cancellation,
    deadline: Instant,
}

impl Opening {
    fn install(self, info: &StreamInfo, ctx: &ProviderContext) -> Option<Observer> {
        let Self {
            startup,
            release,
            operation,
            logger,
            cancel,
            deadline,
        } = self;
        let instance =
            match startup.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(result) => result?,
                Err(_) => {
                    disabled(
                        &logger,
                        operation,
                        "The observer did not start before the deadline",
                        None,
                    );
                    return None;
                }
            };

        if cancel.is_cancelled() {
            disabled(&logger, operation, "The provider is already retiring", None);
            return None;
        }
        // ProviderScope executes its defers serially. Dispatch retirement
        // without waiting for native code or affecting the encoder's claims.
        ctx.defer_cleanup(move || {
            let _ = release.send(Instant::now() + RETIRE_BUDGET);
            Ok(())
        });
        Some(Observer {
            instance,
            info: stream(info),
            operation,
            logger,
            cancel,
            active: true,
            last: Outcome::Fulfilled,
        })
    }
}

fn retire(instance: Instance, logger: Logger, operation: &'static str, deadline: Instant) {
    let warn = move |reason: &str, audit_id: Option<u64>| {
        let mut warning = Warning::new(
            "Could not confirm portable media observer cleanup",
            bounded(reason),
            "The host continues independent media provider cleanup",
        )
        .for_operation(operation, FailureAction::Degrade);
        warning.audit_id = audit_id;
        let _ = logger.record_warning(warning);
    };

    // Supervise independently of the provider and the library. Even if a
    // watchdog cannot start, this owner still attempts exactly one destroy.
    let watch = warn.clone();
    let (done, finished) = mpsc::channel();
    let watchdog = thread::Builder::new()
        .name("vibe-media-watch".into())
        .spawn(move || {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if !matches!(finished.recv_timeout(remaining), Ok(at) if at <= deadline) {
                watch("The observer did not confirm release within 250 ms", None);
            }
        });
    if watchdog.is_err() {
        warn("Could not start the observer cleanup monitor", None);
    }
    let host = instance.lock().unwrap_or_else(|e| e.into_inner()).take();
    let result = host.map(close);
    let _ = done.send(Instant::now());
    if let Some(Err(error)) = result {
        warn(error.reason(), error.audit_id());
    }
}

fn disabled(logger: &Logger, operation: &str, reason: &str, audit_id: Option<u64>) {
    let reason = bounded(reason);
    let reason = if reason.is_empty()
        || reason
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        "The observer did not provide a log-safe reason"
    } else {
        reason
    };
    let mut warning = Warning::new(
        "Portable media observer disabled",
        reason,
        "Media continues without this observer until the provider reopens",
    )
    .for_operation(operation, FailureAction::Degrade);
    warning.audit_id = audit_id;
    let _ = logger.record_warning(warning);
}

struct Observer {
    instance: Instance,
    info: Stream,
    operation: &'static str,
    logger: Logger,
    cancel: Cancellation,
    active: bool,
    last: Outcome,
}

impl Observer {
    fn retire(&mut self, reason: &str, audit_id: Option<u64>) {
        self.active = false;
        disabled(&self.logger, self.operation, reason, audit_id);
    }

    fn report(&self, action: FailureAction, diagnostic: &Diagnostic) {
        let mut warning = Warning::new(
            "Portable media observation changed",
            bounded(&diagnostic.reason),
            bounded(&diagnostic.effect),
        )
        .for_operation(self.operation, action);
        warning.audit_id = diagnostic.audit_id;
        let _ = self.logger.record_warning(warning);
    }

    fn send(&mut self, media: Media<'_>) {
        if !self.active || self.cancel.is_cancelled() {
            return;
        }
        // Each instance has one provider and one retirement step. Never
        // wait for another observer or acquire a session-wide lock.
        let reply = {
            let Ok(mut slot) = self.instance.try_lock() else {
                return;
            };
            let Some(host) = slot.as_mut() else { return };
            host.observe(&self.info, media)
        };
        match reply {
            Ok(reply) if reply.outcome != self.last => {
                match &reply.outcome {
                    Outcome::Fulfilled => {}
                    Outcome::Fallback(d) => self.report(FailureAction::UseFallback, d),
                    Outcome::Degraded(d) => self.report(FailureAction::Degrade, d),
                }
                self.last = reply.outcome;
            }
            Ok(_) => {}
            Err(error) => {
                let d = &error.diagnostic;
                if error.status == Status::Contract {
                    self.active = false;
                    let mut warning = Warning::new(
                        "Portable media observer violated its contract",
                        bounded(&d.reason),
                        "Media continues without this observer until the provider reopens",
                    )
                    .for_operation(self.operation, FailureAction::Degrade);
                    warning.audit_id = d.audit_id;
                    let _ = self.logger.record_warning(warning);
                } else {
                    self.retire(&d.reason, d.audit_id);
                }
            }
        }
    }

    fn raw(&mut self, frame: &EncoderFrame) {
        if !self.active || self.cancel.is_cancelled() {
            return;
        }
        let mut planes = [Plane::default(); 4];
        match raw_view(frame, &mut planes) {
            Ok(view) => self.send(view),
            Err(reason) => self.retire(reason, None),
        }
    }
}

impl StreamHooks for Observers {
    fn encoder(&self, info: &StreamInfo, ctx: &ProviderContext, hooks: &mut EncoderHooks) {
        // Start both grants before waiting so their startup budgets overlap.
        let raw = self.begin(self.raw, "media.raw_video", ctx);
        let coded = self.begin(self.coded, "media.coded_video", ctx);
        if let Some(mut observer) = raw.and_then(|start| start.install(info, ctx)) {
            hooks.before(move |frame| observer.raw(frame));
        }
        if let Some(mut observer) = coded.and_then(|start| start.install(info, ctx)) {
            hooks.after(move |result| {
                if let Ok(Some(units)) = result {
                    for unit in units {
                        if !observer.active {
                            break;
                        }
                        // Inner hooks may replace encoder output. Do not
                        // mislabel a unit contradicting the negotiated codec.
                        if unit.pyrowave.is_some()
                            != (observer.info.codec == bindings::Codec::PyroWave)
                            || unit
                                .pyrowave
                                .is_some_and(|meta| meta.critical_bytes > unit.bytes.len())
                        {
                            observer.retire(
                                "The coded unit does not match the negotiated framing",
                                None,
                            );
                            break;
                        }
                        observer.send(Media::CodedVideo {
                            sequence: unit.sequence,
                            timestamp_ns: unit.timestamp_ns,
                            codec: observer.info.codec,
                            keyframe: unit.keyframe,
                            after_invalidation: unit.after_reference_invalidation,
                            data: &unit.bytes,
                        });
                    }
                }
            });
        }
    }

    fn audio(&self, info: &StreamInfo, ctx: &ProviderContext, hooks: &mut AudioHooks) {
        let opus = self.begin(self.audio && info.audio, "media.opus", ctx);
        if let Some(mut observer) = opus.and_then(|start| start.install(info, ctx)) {
            hooks.after(move |result| {
                if let Ok(Some(packet)) = result {
                    observer.send(Media::Opus {
                        sequence: packet.sequence,
                        // AudioPacket only carries a capture sequence.
                        timestamp_ns: 0,
                        data: &packet.data,
                    });
                }
            });
        }
    }
}

// The SDK enum has no specified numeric representation. Map each value
// explicitly so adding a format requires reviewing its ABI interpretation.
pub(crate) fn pixel_format(format: encoder::PixelFormat) -> bindings::PixelFormat {
    use bindings::PixelFormat as Wire;
    use encoder::PixelFormat::*;
    match format {
        Rgba8 => Wire::Rgba8,
        Bgra8 => Wire::Bgra8,
        Rgb10a2 => Wire::Rgb10a2,
        Bgr10a2 => Wire::Bgr10a2,
        Rgba16Float => Wire::Rgba16Float,
        Nv12 => Wire::Nv12,
        P010 => Wire::P010,
        I420 => Wire::I420,
        I444 => Wire::I444,
        I420P10 => Wire::I420P10,
        I444P10 => Wire::I444P10,
    }
}

fn raw_view<'a>(
    frame: &'a EncoderFrame,
    planes: &'a mut [Plane<'a>; 4],
) -> Result<Media<'a>, &'static str> {
    frame
        .validate()
        .map_err(|_| "Invalid encoder input layout")?;
    let (format, count) = match frame {
        EncoderFrame::Cpu(cpu) => {
            for (index, layout) in cpu.planes.iter().enumerate() {
                let stride = layout
                    .stride
                    .try_into()
                    .map_err(|_| "The CPU stride exceeds the native interface limit")?;
                let bytes = cpu.plane_bytes(index).ok_or("Invalid CPU plane layout")?;
                // Do not include a second plane inside the row padding
                // exposed by this contiguous borrowed view.
                let end = layout.offset + bytes.len();
                if cpu
                    .planes
                    .iter()
                    .enumerate()
                    .any(|(i, p)| i != index && (layout.offset..end).contains(&p.offset))
                {
                    return Err("The encoder input has overlapping CPU planes");
                }
                planes[index] = Plane::cpu(bytes, stride);
            }
            (RawFormat::Cpu(pixel_format(cpu.format)), cpu.planes.len())
        }
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        EncoderFrame::DmaBuf(dma) => {
            use std::os::fd::AsFd;
            for (slot, plane) in planes.iter_mut().zip(&dma.planes) {
                *slot = Plane::dma_buf(
                    plane.dma_buf.as_fd(),
                    plane.offset,
                    plane.pitch,
                    plane.acquire_fence.as_ref().map(AsFd::as_fd),
                    dma.fourcc,
                    dma.modifier,
                    (dma.width, dma.height),
                );
            }
            (
                RawFormat::DmaBuf {
                    fourcc: dma.fourcc,
                    modifier: dma.modifier,
                },
                dma.planes.len(),
            )
        }
        EncoderFrame::Native(native) => {
            if native.resource.synchronization() != NativeSync::Ready {
                return Err(
                    "The native surface requires synchronization unavailable to this observer",
                );
            }
            let owner = &native.resource;
            let dimensions = (native.width, native.height);
            // SAFETY: frame.validate() checked the private resource kind,
            // including the unsafe Core Video constructor's retained owner,
            // and rejected nonzero CV subresources. D3D11 is an OS import
            // token. Only ready surfaces are exposed and both borrows end
            // before the frame returns to the encoder.
            #[allow(unsafe_code)]
            let (format, plane) = unsafe {
                match native.format {
                    NativeFormat::D3d11Texture(format) => {
                        let pixels = pixel_format(format);
                        (
                            RawFormat::D3d11(pixels),
                            Plane::d3d11(
                                owner,
                                owner.handle(),
                                native.subresource_index,
                                pixels,
                                dimensions,
                            ),
                        )
                    }
                    NativeFormat::CvPixelBuffer(format) => {
                        let pixels = pixel_format(format);
                        (
                            RawFormat::CvPixelBuffer(pixels),
                            Plane::cv_pixel_buffer(owner, owner.handle(), pixels, dimensions),
                        )
                    }
                }
            };
            planes[0] = plane;
            (format, 1)
        }
    };
    let (width, height) = frame.dimensions();
    Ok(Media::RawVideo {
        sequence: frame.sequence(),
        timestamp_ns: frame.timestamp_ns(),
        width,
        height,
        format,
        planes: &planes[..count],
    })
}
