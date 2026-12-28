//! Only the embedding host can authorize work on its session. The SDK owns
//! rollback, the desktop generation, connector reservations and capture broker.
use super::*;
use engine::linux::{self, Request, Route, Session, placement::Placement};
use host::{
    encoder::EncoderFrame,
    outcome::Decision,
    stream::{CaptureProvider, ProviderError},
};
use serde::Serialize;
use std::{
    io,
    time::{Duration, Instant},
};
use streaming_host_virtual_screen::{CaptureDenial, VirtualFrame, VirtualScreenCapture};

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub(super) enum Process {
    CaptureBroker,
}

// This role runs only inside the dedicated service. Neither a request body
// nor an ordinary capture endpoint can nominate process file descriptors.
fn broker_descriptor(name: &str, kind: &str) -> Result<i32> {
    let pin = resource(name, kind)?;
    if pin.len() != 0 {
        return Err(Error::invalid(
            "expected an opaque capture broker descriptor",
        ));
    }
    i32::try_from(pin.address().get() - 1)
        .map_err(|_| Error::invalid("invalid capture broker descriptor"))
}

fn serve_capture_broker() -> Result<Vec<u8>> {
    let socket = broker_descriptor("capture.socket", "virtual-screen.socket")?;
    let stop = broker_descriptor("capture.stop", "virtual-screen.stop")?;
    if socket == stop {
        return Err(Error::invalid(
            "capture broker requires separate descriptors",
        ));
    }
    let copy = |fd| {
        crate::encoder::media::duplicate(fd)
            .map_err(|_| Error::invalid("cannot duplicate capture broker descriptor"))
    };
    streaming_host_virtual_screen::serve_capture_broker(copy(socket)?, copy(stop)?)?;
    Ok(Vec::new())
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Prepare {
    width: u32,
    height: u32,
    refresh_millihz: u32,
    manage: Option<bool>,
    exclusive: Option<bool>,
    hdr: Option<bool>,
}

struct Active {
    session: Session,
    request: Request,
    decision: Decision,
}

impl Active {
    fn status(&self) -> Result<Vec<u8>> {
        let session = &self.session;
        json(object!({
            "route":match session.route() {Route::Owned => "owned", Route::Existing => "existing"},
            "owned_extension":session.owned_extension(),
            "owns_sdr":session.owns_sdr(),
            "is_wayland":session.is_wayland(),
            "used_layout_fallback":session.used_layout_fallback(),
            "used_refresh_fallback":session.used_refresh_fallback(),
            "decision":self.decision,
        }))
    }
}

#[derive(PartialEq)]
enum Phase {
    Ready,
    Armed,
    Watching,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Launch {
    pid: u32,
    steam_id: Option<String>,
    track_descendants: bool,
    group: Option<(u32, u64)>,
}

pub(super) struct Runtime {
    gate: Gate,
    watcher: Option<(Phase, Placement)>,
    pub(super) capture: Option<Box<dyn CaptureProvider<Frame = VirtualFrame>>>,
    active: Option<Active>,
}

impl Runtime {
    pub(super) fn new(gate: Gate) -> Self {
        Self {
            gate,
            watcher: None,
            capture: None,
            active: None,
        }
    }

    fn session(&self) -> Result<&Active> {
        self.active
            .as_ref()
            .ok_or_else(|| Error::invalid("prepare a display first"))
    }

    fn close_capture(&mut self) -> Result<()> {
        if let Some(mut source) = self.capture.take() {
            source.cleanup().map_err(|error| {
                error.warn(
                    &self.gate.capture_log,
                    "Virtual Screen cleanup failed",
                    "The capture provider was dropped.",
                );
                Error::failed(error.reason())
            })?;
        }
        Ok(())
    }

    fn retire(&mut self) -> Result<()> {
        self.watcher.take();
        let cleanup = self.close_capture();
        self.active.take();
        cleanup
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        let _ = self.retire();
    }
}

fn capture_error(error: ProviderError) -> Error {
    let denial = error
        .downcast_ref::<io::Error>()
        .and_then(io::Error::get_ref)
        .and_then(|e| e.downcast_ref::<CaptureDenial>());
    match denial {
        Some(denial) => Error::failed(format!("virtual_screen.{denial:?}: {denial}")),
        None => Error::failed(error),
    }
}

impl Display {
    fn authorize(&self, method: &str, request: impl Serialize) -> Result<&Peer> {
        self.runtime
            .gate
            .authorize(method, self.selection(), request)
    }

    fn prepare(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let runtime = &self.runtime;
        if runtime.active.is_some() || runtime.watcher.is_some() || runtime.capture.is_some() {
            return Err(Error::invalid("retire display resources before preparing"));
        }
        let mut spec: Prepare = parse(input)?;
        if spec.width == 0 || spec.height == 0 || spec.refresh_millihz == 0 {
            return Err(Error::invalid(
                "display dimensions and refresh must be positive",
            ));
        }
        let (manage, exclusive) = match (method, spec.manage, spec.exclusive) {
            ("prepare_monitor", None, None) => (true, false),
            ("prepare", Some(manage), Some(exclusive)) if spec.hdr.is_none() => {
                spec.hdr = Some(false);
                (manage, exclusive)
            }
            ("prepare_hdr", Some(manage), Some(exclusive)) => (manage, exclusive),
            _ => return Err(Error::invalid("incompatible display preparation options")),
        };
        spec.manage = Some(manage);
        spec.exclusive = Some(exclusive);
        self.authorize(method, &spec)?;
        runtime.gate.check_cancel()?;
        let cancelled = || runtime.gate.cancelled();
        let request = Request {
            connector: self.source.connector,
            card: self.source.card,
            mode: engine::Mode {
                width: spec.width,
                height: spec.height,
                refresh_millihz: spec.refresh_millihz,
            },
        };
        let logger = runtime.gate.display_log.clone();
        let report = match method {
            "prepare" => linux::prepare(request, manage, exclusive, logger, cancelled),
            "prepare_hdr" => {
                linux::prepare_hdr(request, manage, exclusive, spec.hdr, logger, cancelled)
            }
            _ => linux::prepare_monitor(request, spec.hdr, logger, cancelled),
        };
        let fallback = report.result.as_ref().is_ok_and(|s| {
            (manage && s.route() == Route::Existing)
                || s.used_layout_fallback()
                || s.used_refresh_fallback()
        });
        confirmed(
            &runtime.gate.display_log,
            "display_engine.prepare",
            &report.decision,
            report.result.is_ok(),
            fallback,
        )?;
        let session = report.result.map_err(Error::failed)?;
        runtime.gate.check_cancel()?;
        let active = Active {
            session,
            request,
            decision: report.decision,
        };
        let reply = active.status()?;
        self.runtime.active = Some(active);
        Ok(reply)
    }

    fn begin(&mut self, method: &str, input: &[u8]) -> Result<()> {
        if self.runtime.watcher.is_some() {
            return Err(Error::invalid("stop the previous placement watcher first"));
        }
        let watcher = if method == "placement.begin_before" {
            let active = self.runtime.session()?;
            let ms: u32 = parse(input)?;
            self.authorize(method, ms)?;
            active.session.placement_before(
                active.request,
                Instant::now() + Duration::from_millis(ms.into()),
            )?
        } else {
            empty(input)?;
            self.authorize(method, object!({"prepared":self.runtime.active.is_some()}))?;
            if let Some(active) = &self.runtime.active {
                active.session.placement(active.request)?
            } else {
                Placement::begin(self.source.connector, self.runtime.gate.display_log.clone())?
            }
        };
        self.runtime.watcher = Some((Phase::Ready, watcher));
        Ok(())
    }

    // A bad request, denied grant or failed handoff consumes the barrier.
    // Retire it before accepting another attempt, even on a parse failure.
    fn advance(&mut self, method: &str, input: &[u8]) -> Result<()> {
        let (from, to) = if method == "placement.arm" {
            (Phase::Ready, Phase::Armed)
        } else {
            (Phase::Armed, Phase::Watching)
        };
        let (_, mut watcher) = self
            .runtime
            .watcher
            .take_if(|(phase, _)| *phase == from)
            .ok_or_else(|| Error::invalid("placement operation out of order"))?;
        if from == Phase::Ready {
            empty(input)?;
            self.authorize(method, ())?;
            watcher.arm()?;
        } else {
            let launch: Launch = parse(input)?;
            if launch.pid == 0
                || launch
                    .steam_id
                    .as_ref()
                    .is_some_and(|id| id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()))
                || (launch.track_descendants && launch.group.is_none())
            {
                return Err(Error::invalid("invalid placement launch identity"));
            }
            self.authorize(method, &launch)?;
            if let Some(group) = launch.group
                && Placement::group_identity(group.0)? != group
            {
                return Err(Error::failed("placement group generation changed"));
            }
            watcher.watch(
                launch.pid,
                launch.steam_id.as_deref(),
                launch.track_descendants,
                launch.group,
            )?;
        }
        self.runtime.watcher = Some((to, watcher));
        Ok(())
    }

    fn capture_next(&mut self) -> Result<Vec<u8>> {
        let source = self.selection();
        let provider = self
            .runtime
            .capture
            .as_deref_mut()
            .ok_or_else(|| Error::invalid("open Virtual Screen capture first"))?;
        self.runtime
            .gate
            .poll(source, provider, EncoderFrame::DmaBuf, capture_error)
    }

    pub(super) fn platform(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        if let Some(Process::CaptureBroker) = self.process {
            if method != "capture.serve" {
                return Err(Error::unsupported());
            }
            empty(input)?;
            self.runtime.gate.authorize(method, "service_manager", ())?;
            return serve_capture_broker();
        }
        match method {
            "prepare" | "prepare_hdr" | "prepare_monitor" => return self.prepare(method, input),
            "placement.begin" | "placement.begin_before" => self.begin(method, input)?,
            "placement.group_identity" => {
                let pid: u32 = parse(input)?;
                if pid == 0 {
                    return Err(Error::invalid("expected a process group leader"));
                }
                self.authorize(method, pid)?;
                return json(Placement::group_identity(pid)?);
            }
            "placement.arm" | "placement.watch" => self.advance(method, input)?,
            _ => {
                empty(input)?;
                match method {
                    "status" | "monitor_ready" | "request_sdr_repair" => {
                        let session = self.runtime.session()?;
                        self.authorize(method, ())?;
                        match method {
                            "status" => return session.status(),
                            "monitor_ready" => return json(session.session.monitor_ready()),
                            _ => {
                                if !session.session.owns_sdr() {
                                    return Err(Error::failed("display session does not own SDR"));
                                }
                                session.session.request_sdr_repair();
                            }
                        }
                    }
                    "placement.stop" => {
                        self.runtime.watcher.take();
                    }
                    "capture.open" => {
                        if self.runtime.capture.is_some() {
                            return Err(Error::invalid("capture already open"));
                        }
                        self.authorize(method, ())?;
                        let capture = VirtualScreenCapture::open(
                            self.source,
                            self.runtime.gate.capture_log.clone(),
                        )
                        .map_err(capture_error)?;
                        self.runtime.capture = Some(Box::new(capture));
                    }
                    "capture.next" => {
                        let result = self.capture_next();
                        if result.is_err() {
                            let _ = self.runtime.close_capture();
                        }
                        return result;
                    }
                    "capture.close" => self.runtime.close_capture()?,
                    "retire" => self.runtime.retire()?,
                    _ => return Err(Error::unsupported()),
                }
            }
        }
        Ok(Vec::new())
    }
}
