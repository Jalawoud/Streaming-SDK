//! One trusted desktop timeline with replaceable capture and an independently
//! supervised encoder. SDK workers own peer registrations until retirement.
use crate::{
    common::*,
    encoder::{foreign, media},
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
mod layers;
#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    timeout_ms: Option<u64>,
    repeat_ns: Option<u64>,
    #[serde(default)]
    cleanup: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    provider: String,
    config: EncoderConfig,
    require: Option<String>,
}
struct Desktop {
    capture: Option<CaptureLayer<EncoderFrame>>,
    input: DesktopSession,
    encoder: Option<EncoderVideo>,
    frame: Option<EncoderFrame>,
    pending: Option<Pending<Option<EncoderFrame>>>,
    audit: Arc<MemoryAuditRecorder>,
    stopped: Arc<AtomicBool>,
    layers: layers::Layers,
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
        return None;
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
impl CaptureProvider for Source {
    type Frame = EncoderFrame;
    fn capture(&mut self, d: &mut Decision) -> ProviderResult<Option<EncoderFrame>> {
        let result = self.0.invoke("desktop.capture", &[]).and_then(|bytes| {
            if bytes.is_empty() {
                return Ok(None);
            }
            let f = media::decode_frame(&bytes)?;
            // Worker dispatch outlives the callback, so never rely on a peer's
            // descriptor loan after the release of its reply buffer.
            if !matches!(f, EncoderFrame::Cpu(_)) {
                return Err(Error::unsupported());
            }
            Ok(Some(f))
        });
        self.complete("capture.frame", d, result)
    }
    fn cleanup(&mut self) -> host::lifecycle::CleanupResult {
        self.cleanup_for("desktop.capture.cleanup")
    }
}
pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let config: Config = parse(config)?;
    let ms = config.timeout_ms.unwrap_or(1000);
    if !(1..=60000).contains(&ms) || config.repeat_ns == Some(0) {
        return Err(Error::invalid("invalid desktop budget"));
    }
    Ok(Box::new(Desktop {
        capture: None,
        input: DesktopSession::start(logger()).map_err(layer)?,
        encoder: None,
        frame: None,
        pending: None,
        audit: Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(128).unwrap())),
        stopped: Arc::new(AtomicBool::new(false)),
        layers: Default::default(),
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
            "callback" => Arc::new(foreign::Provider {
                peer: self.source()?.0,
                reuse: ResourceReuse::Independent,
            }),
            #[cfg(feature = "vibeshine-encode")]
            "ffmpeg" => Arc::new(vibeshine_encode::FfmpegProvider::default()),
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
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let deadline = Instant::now() + self.timeout;
        let remaining = || deadline.saturating_duration_since(Instant::now());
        let stopped = || self.stopped.load(Ordering::Acquire);
        match method {
            "capture.start" => {
                if self.capture.is_some() {
                    return Err(Error::invalid("capture already running"));
                }
                let source = self.source()?;
                let video = self.input.input();
                self.capture = Some(
                    match self.repeat {
                        Some(interval) => CaptureLayer::start_with_context(
                            logger(),
                            move |_| Ok(CadencedCapture::new(source, interval, clock, retain)),
                            video,
                        ),
                        None => {
                            CaptureLayer::start_with_context(logger(), move |_| Ok(source), video)
                        }
                    }
                    .map_err(layer)?,
                );
                json(())
            }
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
            "request" | "first" | "capture" | "stage" => {
                if self.frame.is_some() || self.pending.is_some() {
                    return Err(Error::invalid("previous frame or request still staged"));
                }
                let frame = match method {
                    "request" => {
                        self.pending = Some(self.capture()?.request_frame().map_err(layer)?);
                        return json(());
                    }
                    "stage" => {
                        let f = media::decode_frame(input)?;
                        if !matches!(f, EncoderFrame::Cpu(_)) {
                            return Err(Error::unsupported());
                        }
                        self.input
                            .input()
                            .encode(f)
                            .map_err(layer)?
                            .wait_timeout(remaining())
                            .map_err(layer)?
                    }
                    "first" => Some(
                        DesktopSession::first_frame(self.capture()?, deadline, stopped, |_| true)
                            .map_err(layer)?,
                    ),
                    _ => self
                        .capture()?
                        .request_frame()
                        .map_err(layer)?
                        .wait_timeout(remaining())
                        .map_err(layer)?,
                };
                self.stage(frame)
            }
            "wait" | "try_wait" => {
                let request = self
                    .pending
                    .take()
                    .ok_or_else(|| Error::invalid("no pending request"))?;
                let result = if method == "wait" {
                    request.wait_timeout(remaining())
                } else if let Some(r) = request.try_wait() {
                    r
                } else {
                    self.pending = Some(request);
                    return Err(layer(LayerError::Busy("capture")));
                };
                self.stage(result.map_err(layer)?)
            }
            "take" => media::encode_frame(&self.frame()?),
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
                if stopped() {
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
                        self.stopped.load(Ordering::Acquire)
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
            _ if method.starts_with("audio.")
                || method.starts_with("input.")
                || method.starts_with("session.")
                || method.starts_with("service.")
                || method == "layers.close" =>
            {
                self.layers.call(self.source()?, method, input, deadline)
            }
            _ => Err(Error::unsupported()),
        }
    }
}
