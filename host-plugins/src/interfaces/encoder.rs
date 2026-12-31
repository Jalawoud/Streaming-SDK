//! Operator-pinned encoder worker adapter. Windows transports CPU frames only.
mod registration;
mod startup;

use super::{
    DiagnosticForwarder, INTERFACE_LOG, SessionInterfaces, TimedStream, WorkerAccount, WorkerMedia,
    diagnostic_forwarder,
};
use crate::{
    Error, PluginSettings, VerifiedModule,
    module::backend::{self, WorkerProcess},
};
#[cfg(target_os = "linux")]
use std::os::{fd::OwnedFd, unix::net::UnixStream};
use std::{
    io,
    sync::LazyLock,
    time::{Duration, Instant},
};
#[cfg(target_os = "linux")]
use streaming_host_sdk::encoder::worker::GAMMA_LUT_MINOR;
use streaming_host_sdk::{
    encoder::{
        AccessUnit, ControlResult, DrainResult, EncoderCandidate, EncoderConfig, EncoderControl,
        EncoderError, EncoderErrorKind, EncoderFrame, EncoderProvider, EncoderResult,
        EncoderSession, SubmitResult,
        worker::{
            Client, OUTPUT_DUE_MINOR, REGION_HINTS_MINOR, RTX_HDR_CONTROL_MINOR,
            supports_startup_handoff, validate_descriptor,
        },
    },
    interfaces::worker::read_descriptor,
    lifecycle::{CleanupResult, ProviderContext},
    logging::{FailureAction, Logger, Warning},
    outcome::{Decision, Disposition, Violation, report_violation},
};
use streaming_host_sdk::{participation::Region, trace::Outcome};
use streaming_host_services::NetworkHost;

#[cfg(windows)]
impl streaming_host_sdk::encoder::worker::EncoderPipe for TimedStream {
    fn set_deadline(&mut self, deadline: Instant) {
        self.deadline = deadline;
    }
}

// A cold launch can spend most of two seconds staging a locked image and
// creating its isolated process. Share the original four seconds across
// staging, descriptor and first request. Neither IPC step gets over two
// seconds. Leave the last second available for the first request even on
// slow starts, and retain headroom under the enclosing five-second limit.
const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(3);
const DESCRIPTOR_TIMEOUT: Duration = Duration::from_secs(2);
// Leave time for a 250 ms retirement before the enclosing layer deadline.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(2);
const FRAME_TIMEOUT: Duration = Duration::from_millis(1_500);
static DIAGNOSTICS: LazyLock<Option<DiagnosticForwarder>> = LazyLock::new(diagnostic_forwarder);

fn descriptor_deadline(initialize_by: Instant, spawned: Instant) -> Instant {
    initialize_by.min(spawned + DESCRIPTOR_TIMEOUT)
}

fn exchange_deadline(now: Instant, timeout: Duration, first_by: &mut Option<Instant>) -> Instant {
    let deadline = now + timeout;
    first_by
        .take()
        .map_or(deadline, |cutoff| cutoff.min(deadline))
}

/// A signed, operator-selected implementation of the normal encoder SDK.
/// Direct calls start separate workers. Live playback may stage a single
/// attempt across enumeration, probe and open with the same approval.
pub struct SignedEncoderProvider {
    module: VerifiedModule,
    interfaces: SessionInterfaces,
    media: WorkerMedia,
    playback: bool,
    logger: Logger,
}

impl SignedEncoderProvider {
    pub fn new(
        module: VerifiedModule,
        account: Option<WorkerAccount>,
        media: WorkerMedia,
    ) -> Result<Self, Error> {
        Ok(Self::with_interfaces(
            module,
            SessionInterfaces::new(account)?,
            media,
        ))
    }

    /// Reuse the embedding host's network grants, audit recorder and authority.
    pub fn with_network(
        module: VerifiedModule,
        account: Option<WorkerAccount>,
        media: WorkerMedia,
        network: NetworkHost,
    ) -> Result<Self, Error> {
        Ok(Self::with_interfaces(
            module,
            SessionInterfaces::with_network(account, network)?,
            media,
        ))
    }

    pub fn with_settings(mut self, settings: PluginSettings) -> Self {
        self.interfaces = self.interfaces.with_settings(settings);
        self
    }

    /// Diagnostics bound to the verified package's publisher and module ID.
    pub fn logger(&self) -> Logger {
        self.logger.clone()
    }

    fn with_interfaces(
        module: VerifiedModule,
        interfaces: SessionInterfaces,
        media: WorkerMedia,
    ) -> Self {
        let logger = INTERFACE_LOG.logger(
            module.owner().into(),
            crate::diagnostic_logger(module.owner()),
            DIAGNOSTICS.clone(),
        );
        Self {
            module,
            interfaces,
            media,
            playback: false,
            logger,
        }
    }

    fn launch(&self) -> EncoderResult<Connection> {
        let db = self
            .interfaces
            .settings
            .as_ref()
            .map(PluginSettings::database);
        let result = (|| -> Result<Connection, Error> {
            let module = self
                .module
                .prepare_launch(db, &self.logger)?
                .ok_or("The worker's required driver is unavailable")?;
            let started = Instant::now();
            let deadline = started + INITIALIZE_TIMEOUT;
            let activation = self.deployment().authorize(module.module(), db)?;
            let call = activation
                .as_ref()
                .map(|a| self.interfaces.media_call(a, "encoder"))
                .transpose()?;
            #[cfg(target_os = "linux")]
            let (control, input, output, media, media_endpoint) = {
                let (control, endpoint) = UnixStream::pair()?;
                let (media, media_endpoint) = UnixStream::pair()?;
                let input = OwnedFd::from(endpoint.try_clone()?).into();
                let output = OwnedFd::from(endpoint).into();
                (
                    TimedStream::new(control, deadline)?,
                    input,
                    output,
                    media,
                    media_endpoint,
                )
            };
            #[cfg(windows)]
            let (control, input, output) = TimedStream::pair(deadline)?;
            #[cfg(windows)]
            let (media, requests, replies) = TimedStream::pair(deadline)?;
            let resources = backend::Resources {
                #[cfg(target_os = "linux")]
                encoder_channel: Some(&media_endpoint),
                #[cfg(windows)]
                encoder_channel: Some((requests, replies)),
                ..self
                    .interfaces
                    .resources(module.module(), &self.media, activation)?
            };
            control.remaining()?;
            let mut connection = Connection {
                call,
                #[cfg(windows)]
                source_active: None,
                control,
                client: Client::with_logger(media, self.logger.clone())?,
                worker: backend::spawn(
                    module.module(),
                    self.interfaces.account,
                    resources,
                    input,
                    output,
                )?,
                logger: self.logger.clone(),
                first_exchange_by: Some(started + DESCRIPTOR_TIMEOUT + CONTROL_TIMEOUT),
                minor: 0,
                handoff: false,
                output_due: None,
            };
            #[cfg(target_os = "linux")]
            drop(media_endpoint);
            let spawned = Instant::now();
            connection.control.deadline = descriptor_deadline(deadline, spawned);
            let initializing = connection.worker.trace.action(
                "worker.encoder.initialize",
                connection
                    .control
                    .deadline
                    .saturating_duration_since(spawned),
            );
            let _scope = initializing.enter();
            connection.control.remaining()?;
            let descriptor = read_descriptor(&mut connection.control)?;
            validate_descriptor(&descriptor)?;
            connection.minor = descriptor.minor;
            connection.handoff = supports_startup_handoff(&descriptor);
            connection.control.remaining()?;
            connection.worker.confirm();
            initializing.finish(Outcome::Completed);
            Ok(connection)
        })();
        result.map_err(|error| {
            let io_error = error.downcast_ref::<io::Error>();
            let kind = if io_error.is_some_and(|error| {
                matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::BrokenPipe
                )
            }) {
                EncoderErrorKind::Interrupted
            } else {
                EncoderErrorKind::Unavailable
            };
            let reason = io_error.map_or_else(
                || "The signed provider could not launch with its approved resources".into(),
                |error| {
                    if error.kind() == io::ErrorKind::Unsupported {
                        return "Incompatible encoder protocol. Rebuild the plugin with the current SDK.".into();
                    }
                    format!(
                        "The isolated encoder startup or handshake failed ({})",
                        error.kind()
                    )
                },
            );
            warn(&self.logger, "encoder.launch", &reason);
            EncoderError::new(kind, reason)
        })
    }
}

impl EncoderProvider for SignedEncoderProvider {
    fn enumerate(&self) -> EncoderResult<Vec<EncoderCandidate>> {
        self.launch()?.enumerate()
    }

    fn probe(
        &self,
        candidate: &str,
        config: &EncoderConfig,
        _: &ProviderContext,
    ) -> EncoderResult<()> {
        self.launch()?.probe(candidate, config)
    }

    fn open(
        &self,
        candidate: &str,
        config: &EncoderConfig,
        _: &ProviderContext,
    ) -> EncoderResult<Box<dyn EncoderSession>> {
        self.launch()?.open(candidate, config)
    }
}

impl Connection {
    fn enumerate(&mut self) -> EncoderResult<Vec<EncoderCandidate>> {
        self.exchange("encoder.enumerate", CONTROL_TIMEOUT, |client, stream, _| {
            client.enumerate(stream)
        })
    }

    fn probe(&mut self, candidate: &str, config: &EncoderConfig) -> EncoderResult<()> {
        self.exchange("encoder.probe", CONTROL_TIMEOUT, |client, stream, _| {
            client.probe(stream, candidate, config)
        })
    }

    fn open(
        mut self,
        candidate: &str,
        config: &EncoderConfig,
    ) -> EncoderResult<Box<dyn EncoderSession>> {
        self.exchange("encoder.open", CONTROL_TIMEOUT, |client, stream, _| {
            client.open(stream, candidate, config)
        })?;
        Ok(Box::new(Session {
            logger: self.logger.clone(),
            connection: Some(self),
            regions: None,
        }))
    }
}

struct Connection {
    // Close both channels before waiting for process retirement. Control EOF
    // gives the provider its normal cleanup path.
    control: TimedStream,
    first_exchange_by: Option<Instant>,
    client: Client,
    worker: WorkerProcess,
    call: Option<streaming_security::Call>,
    #[cfg(windows)]
    source_active: Option<std::sync::Arc<dyn Fn() -> bool + Send + Sync>>,
    logger: Logger,
    minor: u16,
    handoff: bool,
    output_due: Option<bool>,
}
impl Connection {
    fn shutdown(&mut self) {
        self.control.shutdown();
        self.client.shutdown();
    }

    fn authorized(&self) -> bool {
        #[cfg(windows)]
        if self.source_active.as_ref().is_some_and(|active| !active()) {
            return false;
        }
        self.worker.active() && self.call.as_ref().is_none_or(|call| call.chain().active())
    }

    fn exchange<T>(
        &mut self,
        operation: &'static str,
        timeout: Duration,
        invoke: impl FnOnce(&Client, &mut TimedStream, Instant) -> io::Result<EncoderResult<T>>,
    ) -> EncoderResult<T> {
        self.try_exchange(operation, timeout, invoke)
            .inspect_err(|error| warn(&self.logger, operation, error.reason()))?
    }

    fn try_exchange<T>(
        &mut self,
        operation: &'static str,
        timeout: Duration,
        invoke: impl FnOnce(&Client, &mut TimedStream, Instant) -> io::Result<EncoderResult<T>>,
    ) -> EncoderResult<EncoderResult<T>> {
        if !self.authorized() {
            return Err(EncoderError::new(
                EncoderErrorKind::Interrupted,
                "The isolated encoder permission or source was withdrawn",
            ));
        }
        let now = Instant::now();
        let deadline = exchange_deadline(now, timeout, &mut self.first_exchange_by);
        let activity = self
            .worker
            .trace
            .action(operation, deadline.saturating_duration_since(now));
        let _scope = activity.enter();
        self.control.deadline = deadline;
        match self
            .control
            .remaining()
            .and_then(|_| invoke(&self.client, &mut self.control, deadline))
            .and_then(|reply| self.control.remaining().map(|_| reply))
        {
            Ok(_) if !self.authorized() => {
                // A grant can expire while a frame is in transit. Discard any
                // late acknowledgement or coded output from that generation.
                activity.finish(Outcome::Failed);
                Err(EncoderError::new(
                    EncoderErrorKind::Interrupted,
                    "The isolated encoder permission or source was withdrawn during the operation",
                ))
            }
            Ok(reply) => {
                activity.result(&reply);
                Ok(reply)
            }
            Err(error) => {
                self.shutdown();
                let reason = if let Some(violation) =
                    error.get_ref().and_then(|e| e.downcast_ref::<Violation>())
                {
                    report_violation(
                        &self.logger,
                        operation,
                        violation.0,
                        "The encoder attempt cannot be confirmed. The host assesses available routes.",
                    );
                    violation.0.to_owned()
                } else {
                    format!("The isolated encoder channel failed ({})", error.kind())
                };
                activity.finish(if error.kind() == io::ErrorKind::TimedOut {
                    Outcome::TimedOut
                } else {
                    Outcome::Failed
                });
                Err(EncoderError::new(EncoderErrorKind::Interrupted, reason))
            }
        }
    }
}

fn warn(logger: &Logger, operation: &'static str, reason: &str) {
    let _ = logger.record_warning(Warning::new(
        "Could not use the isolated encoder", reason,
        "This worker cannot finish the operation. The host can assess another compatible backend.",
    ).for_operation(operation, FailureAction::FailOperation));
}

struct Session {
    connection: Option<Connection>,
    regions: Option<(u64, Vec<Region>)>,
    logger: Logger,
}
impl Session {
    fn exchange<T>(
        &mut self,
        operation: &'static str,
        invoke: impl FnOnce(&Client, &mut TimedStream, Instant) -> io::Result<EncoderResult<T>>,
    ) -> EncoderResult<T> {
        self.with_connection(|connection| connection.exchange(operation, FRAME_TIMEOUT, invoke))
    }

    fn with_connection<T>(
        &mut self,
        invoke: impl FnOnce(&mut Connection) -> EncoderResult<T>,
    ) -> EncoderResult<T> {
        let connection = self.connection.as_mut().ok_or_else(|| {
            EncoderError::new(
                EncoderErrorKind::Interrupted,
                "The isolated encoder worker was retired",
            )
        })?;
        let result = invoke(connection);
        if result
            .as_ref()
            .is_err_and(|error| error.kind() == EncoderErrorKind::Interrupted)
        {
            self.connection.take();
        }
        result
    }
}
impl EncoderSession for Session {
    fn set_regions(&mut self, sequence: u64, regions: &[Region]) {
        self.regions = self
            .connection
            .as_ref()
            .filter(|connection| connection.minor >= REGION_HINTS_MINOR)
            .filter(|_| (1..=16).contains(&regions.len()))
            .map(|_| (sequence, regions.to_vec()));
    }

    fn submit_reported(
        &mut self,
        frame: EncoderFrame,
        decision: &mut Decision,
    ) -> EncoderResult<SubmitResult> {
        const OPERATION: &str = "encoder.submit";
        // Local validation and retirement can fail before reaching the SDK
        // client. A previous call's explanation cannot settle this one.
        *decision = Decision::default();
        let (width, height) = frame.dimensions();
        let regions = self
            .regions
            .take()
            .filter(|(sequence, hints)| {
                *sequence == frame.sequence()
                    && hints.iter().all(|region| region.fits(width, height))
            })
            .map(|(_, hints)| hints)
            .unwrap_or_default();
        self.with_connection(|connection| {
            #[cfg(target_os = "linux")]
            if connection.minor < GAMMA_LUT_MINOR
                && matches!(&frame, EncoderFrame::DmaBuf(frame) if frame.gamma_lut.is_some())
            {
                return Err(EncoderError::new(
                    EncoderErrorKind::Unsupported,
                    "The isolated encoder protocol cannot carry the calibrated CRTC gamma LUT",
                )
                .with_requirement("Preserve the captured display's color calibration"));
            }
            Client::validate_frame(&frame)?;
            connection.output_due = None;
            connection
                .try_exchange(OPERATION, FRAME_TIMEOUT, |client, stream, deadline| {
                    client.submit_reported_with_regions(stream, frame, &regions, deadline, decision)
                })
                .inspect_err(|_| {
                    // A received decision does not settle a timed-out exchange.
                    *decision = Decision::default();
                })?
        })
        .inspect_err(|error| {
            if decision.disposition() == Disposition::Pending {
                *decision = Decision::explained(
                    &self.logger,
                    error.warning(
                        OPERATION,
                        FailureAction::FailOperation,
                        "Could not use the isolated encoder",
                        "This worker cannot finish the submission. The host can assess another compatible backend.",
                    ),
                );
            }
        })
    }

    fn poll(&mut self) -> EncoderResult<Option<AccessUnit>> {
        let supports_output_due = self
            .connection
            .as_ref()
            .is_some_and(|connection| connection.minor >= OUTPUT_DUE_MINOR);
        if supports_output_due {
            match self.exchange("encoder.poll", Client::poll_with_due) {
                Ok((output, due)) => {
                    if let Some(connection) = &mut self.connection {
                        connection.output_due = output.is_none().then_some(due);
                    }
                    Ok(output)
                }
                Err(error) => Err(error),
            }
        } else {
            match self.exchange("encoder.poll", Client::poll) {
                Ok(output) => {
                    if let Some(connection) = &mut self.connection {
                        // Older workers cannot distinguish a valid lookahead
                        // tail from a stall. Capacity and drain remain bounded.
                        connection.output_due = Some(false);
                    }
                    Ok(output)
                }
                Err(error) => Err(error),
            }
        }
    }

    fn output_due(&mut self) -> EncoderResult<bool> {
        Ok(self
            .connection
            .as_ref()
            .and_then(|connection| connection.output_due)
            .unwrap_or(false))
    }

    fn control(&mut self, control: EncoderControl) -> EncoderResult<ControlResult> {
        let logger = self.logger.clone();
        self.control_reported(control, &logger, &mut Decision::default())
    }

    fn control_reported(
        &mut self,
        control: EncoderControl,
        _logger: &Logger,
        decision: &mut Decision,
    ) -> EncoderResult<ControlResult> {
        const OPERATION: &str = "encoder.control";
        *decision = Decision::default();
        self.with_connection(|connection| {
            if let EncoderControl::SetRtxHdr(_) = control
                && connection.minor < RTX_HDR_CONTROL_MINOR
            {
                *decision = Decision::explained(
                    &connection.logger,
                    Warning::new(
                        "The worker cannot update RTX HDR",
                        "This worker speaks encoder protocol 1.0",
                        "The isolated encoder continues with its previous processing settings.",
                    )
                    .for_operation(OPERATION, FailureAction::Degrade),
                );
                return Ok(ControlResult::Unsupported);
            }
            connection.output_due = None;
            let minor = connection.minor;
            connection
                .try_exchange(OPERATION, FRAME_TIMEOUT, |client, stream, _| {
                    client.control_reported(stream, control, minor, decision)
                })
                .inspect_err(|_| *decision = Decision::default())?
        })
        .inspect_err(|error| {
            if decision.disposition() == Disposition::Pending {
                *decision = Decision::explained(
                    &self.logger,
                    error.warning(
                        OPERATION,
                        FailureAction::FailOperation,
                        "Could not use the isolated encoder",
                        "The selected worker could not apply the requested encoder control.",
                    ),
                );
            }
        })
    }

    fn drain(&mut self) -> EncoderResult<DrainResult> {
        if let Some(connection) = &mut self.connection {
            connection.output_due = None;
        }
        self.exchange("encoder.drain", Client::drain)
    }

    fn cleanup(&mut self) -> CleanupResult {
        self.connection.take();
        Ok(())
    }
}

#[cfg(test)]
mod startup_deadlines {
    use super::*;

    #[test]
    fn cold_process_creation_shares_the_first_operation_budget() {
        let started = Instant::now();
        let at = |ms| started + Duration::from_millis(ms);
        let initialize_by = started + INITIALIZE_TIMEOUT;
        assert_eq!(descriptor_deadline(initialize_by, at(0)), at(2000));
        // A valid descriptor arriving 20 ms after a 2.1 s cold launch
        // must still be examined. Late processes cannot reset the deadline.
        assert_eq!(descriptor_deadline(initialize_by, at(2100)), at(3000));
        assert_eq!(descriptor_deadline(initialize_by, at(3500)), at(3000));
        let mut first_by = Some(started + DESCRIPTOR_TIMEOUT + CONTROL_TIMEOUT);
        assert_eq!(
            exchange_deadline(at(2120), CONTROL_TIMEOUT, &mut first_by),
            at(4000)
        );
        // The handoff keeps an ordinary control timeout after enumeration.
        assert_eq!(
            exchange_deadline(at(3200), CONTROL_TIMEOUT, &mut first_by),
            at(5200)
        );
        assert_eq!(
            exchange_deadline(at(5100), FRAME_TIMEOUT, &mut first_by),
            at(6600)
        );
    }

    #[test]
    fn prompt_start_never_extends_an_ipc_wait_or_revives_expired_work() {
        let now = Instant::now();
        let mut first_by = Some(now + DESCRIPTOR_TIMEOUT + CONTROL_TIMEOUT);
        assert_eq!(
            exchange_deadline(now, CONTROL_TIMEOUT, &mut first_by),
            now + CONTROL_TIMEOUT
        );
        let mut expired = Some(now);
        assert_eq!(
            exchange_deadline(now + Duration::from_secs(5), CONTROL_TIMEOUT, &mut expired),
            now
        );
    }
}
