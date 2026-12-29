//! One trusted desktop timeline with replaceable capture and an independently
//! supervised encoder. SDK workers own peer registrations until retirement.
use crate::{
    common::*,
    encoder::{foreign, media},
    state::context,
};
use host::{
    encoder::{AccessUnit, CpuFrame, DrainResult, EncoderConfig, EncoderFrame, EncoderProvider},
    lifecycle::ResourceReuse,
    logging::{FailureAction, Logger, Warning},
    outcome::Decision,
    stream::{CaptureProvider, ProviderResult},
};
use serde::Deserialize;
use serde_json::json as object;
use services::{
    MemoryAuditRecorder, NetworkHost, StderrEmergencyLog,
    desktop_session::{self, CadencedCapture, DesktopSession},
    encoder::{EncoderRegistry, EncoderSelection, EncoderVideo},
    stream_layers::{CaptureLayer, LayerError, Pending},
};
use std::{
    num::NonZeroUsize,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
mod frames;
mod layers;
mod service;
mod startup;
#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    timeout_ms: Option<u64>,
    repeat_ns: Option<u64>,
    #[serde(default)]
    watch_stop: bool,
    #[serde(default)]
    cleanup: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    provider: String,
    #[cfg(feature = "host-modules")]
    backends: Option<Vec<String>>,
    config: EncoderConfig,
    require: Option<String>,
}
struct Desktop {
    capture: Option<CaptureLayer<EncoderFrame>>,
    input: DesktopSession,
    encoder: Option<EncoderVideo>,
    frame: Option<EncoderFrame>,
    pending: Option<Pending<Option<EncoderFrame>>>,
    wake: bool,
    audit: Arc<MemoryAuditRecorder>,
    stopped: Arc<AtomicBool>,
    watch_stop: bool,
    layers: layers::Layers,
    services: service::Services,
    peer: Option<Peer>,
    timeout: Duration,
    repeat: Option<Duration>,
    cleanup: bool,
}

fn layer(e: LayerError) -> Error {
    match e {
        LayerError::Busy(_) => Error {
            code: 4,
            message: e.to_string(),
        },
        LayerError::Provider(name, _) => Error::failed(format!("{name} provider failed")),
        _ => Error::failed(e),
    }
}
fn clock() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}
fn retain(frame: &EncoderFrame) -> Option<EncoderFrame> {
    let EncoderFrame::Cpu(cpu) = frame else {
        return frame.retain_cv_pixel_buffer();
    };
    Some(EncoderFrame::Cpu(CpuFrame {
        bytes: cpu.bytes.clone(),
        planes: cpu.planes.clone(),
        ..*cpu
    }))
}
fn logger() -> Logger {
    Logger::stderr("streaming-abi.desktop")
}
#[derive(Clone)]
struct Source(Peer, bool);
impl Source {
    fn complete<T>(&self, op: &str, d: &mut Decision, r: Result<T>) -> ProviderResult<T> {
        match r {
            Ok(item) => Ok(d.fulfill(item)),
            Err(_) => {
                *d = Decision::explained(
                    &logger(),
                    Warning::new(
                        "Desktop callback failed",
                        "The provider failed or returned an invalid reply",
                        "The requested result is unavailable",
                    )
                    .for_operation(op, FailureAction::FailOperation),
                );
                Err("desktop callback failed".into())
            }
        }
    }
    fn cleanup_for(&self, name: &str) -> host::lifecycle::CleanupResult {
        if self.1 {
            self.0.invoke(name, &[]).map_err(|_| {
                host::lifecycle::CleanupFailure::new("Desktop provider cleanup failed")
            })?;
        }
        Ok(())
    }
}
pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let config: Config = parse(config)?;
    let ms = config.timeout_ms.unwrap_or(1000);
    if !(1..=60000).contains(&ms) || config.repeat_ns == Some(0) {
        return Err(Error::invalid("invalid desktop budget"));
    }
    if config.watch_stop && peer.is_none() {
        return Err(Error::invalid("watch_stop requires a trusted peer"));
    }
    Ok(Box::new(Desktop {
        watch_stop: config.watch_stop,
        capture: None,
        input: DesktopSession::start(logger()).map_err(layer)?,
        encoder: None,
        frame: None,
        pending: None,
        wake: false,
        audit: Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(128).unwrap())),
        stopped: Arc::new(AtomicBool::new(false)),
        layers: Default::default(),
        services: service::Services::import(),
        peer,
        timeout: Duration::from_millis(ms),
        repeat: config.repeat_ns.map(Duration::from_nanos),
        cleanup: config.cleanup,
    }))
}
fn batch(units: Vec<AccessUnit>) -> Result<Vec<u8>> {
    let mut out = vec![];
    for unit in units {
        let bytes = media::encode_output(Ok(DrainResult::Output(unit)))?;
        let size = u32::try_from(bytes.len()).map_err(Error::failed)?;
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&bytes);
    }
    Ok(out)
}
impl Desktop {
    fn source(&self) -> Result<Source> {
        Ok(Source(
            self.peer
                .clone()
                .ok_or_else(|| Error::invalid("provider required"))?,
            self.cleanup,
        ))
    }
    fn capture(&self) -> Result<&CaptureLayer<EncoderFrame>> {
        self.capture
            .as_ref()
            .ok_or_else(|| Error::invalid("start capture first"))
    }
    fn encoder(&self) -> Result<&EncoderVideo> {
        self.encoder
            .as_ref()
            .ok_or_else(|| Error::invalid("start encoder first"))
    }
    fn frame(&mut self) -> Result<EncoderFrame> {
        self.frame
            .take()
            .ok_or_else(|| Error::invalid("no staged frame"))
    }
    fn start_encoder(&mut self, start: Start) -> Result<Vec<u8>> {
        if self.encoder.is_some() {
            return Err(Error::invalid("encoder already running"));
        }
        start.config.validate().map_err(Error::invalid)?;
        let provider: Arc<dyn EncoderProvider> = match start.provider.as_str() {
            #[cfg(feature = "host-modules")]
            "callback" if start.backends.is_some() => {
                return Err(Error::invalid("Only FFmpeg accepts backend filters"));
            }
            "callback" => Arc::new(foreign::Provider {
                regions: false,
                peer: self.source()?.0,
                reuse: ResourceReuse::Independent,
            }),
            #[cfg(feature = "host-modules")]
            name => crate::codecs::builtin(name, start.backends.as_deref(), self.peer.as_ref())?,
            #[cfg(all(feature = "streaming-host-encode", not(feature = "host-modules")))]
            "ffmpeg" => Arc::new(streaming_host_encode::FfmpegProvider::default()),
            #[cfg(not(feature = "host-modules"))]
            _ => return Err(Error::unsupported()),
        };
        let mut registry = EncoderRegistry::default();
        registry.add(start.provider, provider, logger());
        let host = NetworkHost::new(self.audit.clone(), Arc::new(StderrEmergencyLog));
        self.stopped = Arc::new(AtomicBool::new(false));
        let stopped = self.stopped.clone();
        let mut request = host.manage_request(move |_| stopped.store(true, Ordering::Release));
        let selection = start
            .require
            .map_or(EncoderSelection::Auto, EncoderSelection::Require);
        let encoder = registry
            .start_for_request(start.config, &mut request, selection, logger(), |_| {
                Default::default()
            })
            .map_err(layer)?;
        encoder.bind_admission(request).map_err(layer)?;
        let selected = encoder.selected().map_err(layer)?;
        self.encoder = Some(encoder);
        json(selected)
    }
    fn stage(&mut self, frame: Option<EncoderFrame>) -> Result<Vec<u8>> {
        let result = json(frame.as_ref().map(|f| {
            object!({
                "sequence": f.sequence(), "timestamp_ns": f.timestamp_ns(),
                "dimensions": f.dimensions(), "kind": f.kind()
            })
        }))?;
        self.frame = frame;
        Ok(result)
    }
}
impl Endpoint for Desktop {
    fn share(&self, name: &str) -> Result<Shared> {
        self.services.share(name, &self.peer)
    }
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let deadline = Instant::now() + self.timeout;
        let remaining = || deadline.saturating_duration_since(Instant::now());
        let stopped = || self.stopped.load(Ordering::Acquire);
        match method {
            "capture.start" => self.start_capture(input),
            "capture.sample" => self.sample(input),
            "capture.retire" | "capture.retire_async" => {
                self.pending = None;
                self.frame = None;
                if let Some(c) = self.capture.take()
                    && method == "capture.retire_async"
                {
                    c.retire_async()
                }
                json(())
            }
            "request" | "request.wake" | "first" | "first.accept" | "capture" | "stage"
            | "stage.try" | "stage.wake" => {
                if self.frame.is_some() || self.pending.is_some() {
                    return Err(Error::invalid("previous frame or request still staged"));
                }
                let frame = match method {
                    "request.wake" => {
                        self.pending = Some(
                            self.capture()?
                                .request_frame_and_wake(&std::thread::current())
                                .map_err(layer)?,
                        );
                        self.wake = true;
                        return json(());
                    }
                    "stage.try" | "stage.wake" => {
                        return self.stage_async(input, method == "stage.wake");
                    }
                    "request" => {
                        self.pending = Some(self.capture()?.request_frame().map_err(layer)?);
                        self.wake = false;
                        return json(());
                    }
                    "stage" => {
                        let f = media::decode_frame(input)?;
                        self.input
                            .input()
                            .encode(f)
                            .map_err(layer)?
                            .wait_timeout(remaining())
                            .map_err(layer)?
                    }
                    "first" | "first.accept" => {
                        Some(self.first(deadline, method == "first.accept")?)
                    }
                    _ => self
                        .capture()?
                        .request_frame()
                        .map_err(layer)?
                        .wait_timeout(remaining())
                        .map_err(layer)?,
                };
                self.stage(frame)
            }
            "wait" | "wait.wake" | "wait.blocking" | "try_wait" => {
                if method == "wait.wake" && !self.wake {
                    return Err(Error::invalid("wake notification not requested"));
                }
                let request = self
                    .pending
                    .take()
                    .ok_or_else(|| Error::invalid("no pending request"))?;
                if method == "wait.wake" {
                    return self.stage(frames::pending_wait(request, deadline)?);
                }
                let result = if method == "wait.blocking" {
                    request.wait()
                } else if method == "wait" {
                    request.wait_timeout(remaining())
                } else if let Some(r) = request.try_wait() {
                    r
                } else {
                    self.pending = Some(request);
                    return Err(layer(LayerError::Busy("capture")));
                };
                self.stage(result.map_err(layer)?)
            }
            "take" => {
                if !matches!(&self.frame, Some(EncoderFrame::Cpu(_))) {
                    return Err(Error::invalid(
                        "take requires a CPU frame; use inspect for native frames",
                    ));
                }
                media::encode_frame(&self.frame()?)
            }
            "inspect" => media::invoke_frame(
                &self.source()?.0,
                "desktop.inspect",
                self.frame
                    .as_ref()
                    .ok_or_else(|| Error::invalid("no staged frame"))?,
            ),
            "qualify.with" => self.qualify_custom(deadline),
            "discard" => {
                self.frame = None;
                json(())
            }
            "encoder.start" => self.start_encoder(parse(input)?),
            "encoder.close" => {
                self.encoder = None;
                json(())
            }
            "encoder.control" => json(self.encoder()?.control(parse(input)?).map_err(layer)?),
            "encoder.selected" => json(self.encoder()?.selected().map_err(layer)?),
            "qualify" | "submit" => {
                if self.cancelled() {
                    return Err(Error::failed("desktop request rejected"));
                }
                self.encoder()?;
                if method == "qualify" {
                    self.capture()?;
                }
                let f = self.frame()?;
                let enc = self.encoder()?;
                if method == "qualify" {
                    let units = desktop_session::qualify(self.capture()?, enc, f, deadline, || {
                        self.cancelled()
                    })
                    .map_err(Error::failed)?;
                    batch(units)
                } else {
                    batch(
                        desktop_session::submit(enc, f, deadline)
                            .map_err(layer)?
                            .wait_timeout(remaining())
                            .map_err(layer)?
                            .unwrap_or_default(),
                    )
                }
            }
            "poll" => batch(
                self.encoder()?
                    .request_output()
                    .map_err(layer)?
                    .wait_timeout(remaining())
                    .map_err(layer)?,
            ),
            "drain" => {
                if self.capture.is_some() || self.frame.is_some() {
                    return Err(Error::invalid("retire capture and consume frames first"));
                }
                let mut units = vec![];
                desktop_session::drain(self.encoder()?, deadline, |unit| units.push(unit))
                    .map_err(layer)?;
                batch(units)
            }
            "audit" => {
                let events = self.audit.snapshot().map_err(Error::failed)?;
                json(events.iter().map(|e| {
                    object!({
                        "target": e.target.serial(), "id": e.id.get(),
                        "reason": e.condition.reason.as_str(), "decision": format!("{:?}",e.decision)
                    })
                }).collect::<Vec<_>>())
            }
            "stopped" => json(stopped()),
            "layers.close" => {
                self.layers = Default::default();
                self.services = Default::default();
                json(())
            }
            _ if method.starts_with("service.") => {
                self.services.call(&self.peer, method, input, deadline)
            }
            _ if method.starts_with("audio.")
                || method.starts_with("input.")
                || method.starts_with("session.")
                || method.starts_with("video.")
                || method.starts_with("cleanup.") =>
            {
                self.layers.call(self.source()?, method, input, deadline)
            }
            _ => Err(Error::unsupported()),
        }
    }
}
