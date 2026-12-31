//! Signed, broker-only processor for an embedding host's selected CPU frames.
//! No implicit capture subscription. The host must bind its current source
//! and PLAY lease. It retains ownership of the original and output policy.
use crate::{
    Database, Error, VerifiedModule,
    permissions::{Activation, Deployment, Review, check_launch},
};
use std::{
    io::{self, Write},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};
use streaming_host_sdk::{
    cpu_processor::{Channel, Format, OPERATION},
    encoder::{CpuFrame, CpuPlane, EncoderFrame, EncoderHooks},
    logging::{FailureAction, Logger, Warning},
    outcome::Completion,
    privileges::{Level, WORKER_INTERFACE, WORKER_MAJOR},
};
use streaming_sandbox::{Sandbox, Snapshot, Supervision, WorkerAccount};

const START: Duration = Duration::from_secs(3);
const MAX_WAIT: Duration = Duration::from_millis(500);

/// An explicit synthetic frame fixture can run in a noninteractive session.
/// A synthetic approval must never be used with a desktop capture.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Synthetic,
    Desktop,
}

/// The selected worker behavior is part of the approval scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    /// Inspect submitted pixels; returned pixels are discarded.
    Read,
    /// Produce an output from a zeroed host buffer without seeing input pixels.
    Write,
    /// Read and transform the submitted pixels.
    Transform,
    /// Generate output from a zeroed host buffer without seeing input pixels.
    Generate,
}

impl Access {
    fn label(self) -> &'static str {
        match self {
            Self::Read => "read only",
            Self::Write => "write from zeroed input",
            Self::Transform => "read and transform",
            Self::Generate => "generate from zeroed input",
        }
    }
}

/// Concrete application-selected authority for one worker and one PLAY.
/// Rotate the resource on source change. The signed package selects none
/// of these values and receives only the frame shape, timing and pixels.
pub struct Config {
    pub application: String,
    pub resource: String,
    pub source: Source,
    pub app_id: u32,
    pub session_id: u64,
    pub generation: u64,
    pub format: Format,
    pub account: Option<WorkerAccount>,
}

impl Config {
    fn deployment(
        &self,
        access: Access,
        module: &VerifiedModule,
        account: WorkerAccount,
    ) -> Result<Deployment<'static>, Error> {
        super::validate_id(&self.application)?;
        super::validate_id(&self.resource)?;
        self.format.byte_count()?;
        let request = module
            .privilege_request()
            .ok_or("CPU processing needs a signed User declaration")?;
        if self.session_id == 0
            || self.generation == 0
            || module.private_defaults
            || !module.files.operations().is_empty()
            || request.level != Level::User
            || request.required.len() != 1
            || !request.optional.is_empty()
            || request.required[0].interface != WORKER_INTERFACE
            || request.required[0].major != WORKER_MAJOR
            || request.required[0].operation != OPERATION
        {
            return Err("expected one signed User process grant and a live source".into());
        }
        let source = match self.source {
            Source::Synthetic => "synthetic",
            Source::Desktop => "desktop",
        };
        // The preference survives a new PLAY. The live processor below still
        // owns an independent source lease, session ID and generation.
        let role = if access == Access::Transform {
            format!(
                "CPU processor v1 · {} · {} {} · app {} · {}x{} BGRA8 full sRGB · capacity 1",
                self.application,
                source,
                self.resource,
                self.app_id,
                self.format.width,
                self.format.height,
            )
        } else {
            format!(
                "CPU processor v1 · {} · {} · {} {} · app {} · {}x{} BGRA8 full sRGB · capacity 1",
                access.label(),
                self.application,
                source,
                self.resource,
                self.app_id,
                self.format.width,
                self.format.height,
            )
        };
        Ok(Deployment::new(role, account)
            .requiring_user(OPERATION)
            .local_playback())
    }

    /// Register the scoped local playback approval. Starts no process.
    pub fn review(&self, module: &VerifiedModule, db: &Database) -> Result<Review, Error> {
        self.review_for(Access::Transform, module, db)
    }

    /// Register an approval for one explicit pixel access role. The role is
    /// included in the durable decision scope.
    pub fn review_for(
        &self,
        access: Access,
        module: &VerifiedModule,
        db: &Database,
    ) -> Result<Review, Error> {
        self.deployment(access, module, WorkerAccount::select(self.account)?)?
            .preview(module, db)?
            .ok_or_else(|| "Missing signed processor review".into())
    }

    /// Open on a trusted management thread. The application must permanently
    /// invalidate source_live before pause, replacement or a desktop switch.
    /// eligible rechecks that the same reviewed source is still permissible.
    pub fn open(
        &self,
        module: &VerifiedModule,
        db: &Database,
        source_live: Arc<AtomicBool>,
        eligible: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<Processor, Error> {
        self.open_for(Access::Transform, module, db, source_live, eligible)
    }

    /// Open the worker with the separately reviewed access role.
    pub fn open_for(
        &self,
        access: Access,
        module: &VerifiedModule,
        db: &Database,
        source_live: Arc<AtomicBool>,
        eligible: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<Processor, Error> {
        let logger = crate::diagnostic_logger(module.owner());
        let start = || -> Result<Processor, Error> {
            let account = WorkerAccount::select(self.account)?;
            let policy = self.deployment(access, module, account)?;
            module
                .prepare_launch(Some(db), &logger)?
                .ok_or("CPU processor driver missing")?;
            let approval = policy
                .authorize(module, Some(db))?
                .ok_or("Missing CPU processor authorization")?;
            check_launch(module, Some(&approval))?;
            if approval.mediator().grants().operations().len() != 1
                || !approval
                    .user_gate(OPERATION)
                    .is_some_and(|gate| gate.active())
            {
                return Err("Missing single-channel CPU processor approval".into());
            }
            #[cfg(windows)]
            if self.source == Source::Desktop
                && !streaming_sandbox::windows::eligible_user_session()?
            {
                return Err(
                    "Raw desktop frames require an ordinary interactive user session".into(),
                );
            }
            let lease = Lease(Arc::new(State {
                approval,
                source_live,
                eligible: Box::new(eligible),
                start: Instant::now(),
                deadline: AtomicU64::new(START.as_nanos() as u64),
                busy: AtomicBool::new(false),
            }));
            let mut sandbox = Sandbox::supervised(module.owner(), &module.artifact, lease.clone());
            sandbox.account = cfg!(target_os = "linux").then_some(account);
            sandbox.reuse = module.worker_reuse();
            sandbox.logger = Logger::new(|_| Ok(()));
            sandbox.broker_only()?;
            let mut process = sandbox.spawn_piped()?;
            let (read, write) = process.take_pipes().ok_or("CPU processor has no pipes")?;
            if !lease.refresh() {
                return Err("CPU processor source expired".into());
            }
            let mut channel = Channel::open(
                read,
                Checked {
                    write,
                    lease: lease.clone(),
                },
                self.format,
            )?;
            lease.finish()?;
            process.confirm();
            let (submit, queue) = mpsc::sync_channel::<Job>(1);
            let actor = lease.clone();
            let diagnostics = logger.clone();
            let worker_access = access;
            thread::Builder::new()
                .name("signed-cpu-processor".into())
                .spawn(move || {
                    while actor.active() {
                        let job = match queue.recv_timeout(Duration::from_millis(100)) {
                            Ok(job) => job,
                            Err(mpsc::RecvTimeoutError::Timeout) => continue,
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        };
                        let result = (|| {
                            if !actor.refresh() {
                                return Err(io::ErrorKind::PermissionDenied.into());
                            }
                            let mut report = channel.process(&job.frame)?;
                            if worker_access == Access::Read {
                                report.result = None;
                            }
                            actor.finish()?;
                            Ok(report)
                        })();
                        let retired = result.is_err();
                        if retired {
                            actor.stop();
                            warn(
                                &diagnostics,
                                "The worker, source, deadline or approval is no longer valid",
                            );
                        }
                        if job.done.send(result).is_err() || retired {
                            break;
                        }
                    }
                    process.retire(false);
                })?;
            Ok(Processor {
                submit,
                lease,
                format: self.format,
                access,
                source: self.source,
                app_id: self.app_id,
                session_id: self.session_id,
                generation: self.generation,
            })
        };
        start().inspect_err(|_| {
            warn(
                &logger,
                "The signed worker, source or approval is unavailable",
            )
        })
    }
}

fn warn(logger: &Logger, reason: &str) {
    let _ = logger.record_warning(
        Warning::new(
            "CPU frame processing unavailable",
            reason,
            "The host receives no replacement image and retains the original frame.",
        )
        .for_operation("frame.process", FailureAction::FailOperation),
    );
}

struct State {
    approval: Activation,
    source_live: Arc<AtomicBool>,
    eligible: Box<dyn Fn() -> bool + Send + Sync>,
    start: Instant,
    deadline: AtomicU64,
    busy: AtomicBool,
}

#[derive(Clone)]
struct Lease(Arc<State>);
impl Lease {
    fn now(&self) -> u64 {
        self.0.start.elapsed().as_nanos() as u64
    }
    fn finish(&self) -> io::Result<()> {
        if !self.refresh() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.0.deadline.store(u64::MAX, Ordering::Release);
        Ok(())
    }
}
impl Supervision for Lease {
    fn owner(&self) -> Option<&str> {
        self.0.approval.owner()
    }
    fn snapshot(&self) -> Snapshot<'_> {
        self.0.approval.snapshot()
    }
    fn active(&self) -> bool {
        self.0.source_live.load(Ordering::Acquire)
            && self.now() < self.0.deadline.load(Ordering::Acquire)
            && self.0.approval.active()
    }
    fn refresh(&self) -> bool {
        self.active() && self.0.approval.refresh() && (self.0.eligible)() && self.active()
    }
    fn confirm(&self) {
        self.0.approval.confirm();
    }
    fn stop(&self) {
        self.0.approval.stop();
    }
}

/// A blocked pipe cannot delay withdrawal of the source or approval.
struct Checked<W> {
    write: W,
    lease: Lease,
}
impl<W: Write> Write for Checked<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if !self.lease.active() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.write.write(&bytes[..bytes.len().min(64 << 10)])
    }
    fn flush(&mut self) -> io::Result<()> {
        self.write.flush()
    }
}

type Report = io::Result<Completion<Option<CpuFrame>>>;
struct Job {
    frame: Arc<CpuFrame>,
    done: SyncSender<Report>,
}

/// At most one outstanding image, including completed, unconsumed results.
pub struct Processor {
    submit: SyncSender<Job>,
    lease: Lease,
    format: Format,
    access: Access,
    source: Source,
    app_id: u32,
    session_id: u64,
    generation: u64,
}
impl Processor {
    pub fn access(&self) -> Access {
        self.access
    }

    pub fn submit(&self, frame: Arc<CpuFrame>, timeout: Duration) -> io::Result<Pending> {
        self.queue_frame(
            &frame,
            matches!(self.access, Access::Write | Access::Generate),
            timeout,
        )
    }

    fn queue_frame(&self, frame: &CpuFrame, zero: bool, timeout: Duration) -> io::Result<Pending> {
        if !self.format.accepts(frame) || timeout.is_zero() || timeout > MAX_WAIT {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if !self.lease.active() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if self.lease.0.busy.swap(true, Ordering::AcqRel) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let until = Instant::now() + timeout;
        self.set_deadline(until);
        let packed = match packed_frame(frame, self.format, zero) {
            Ok(frame) => Arc::new(frame),
            Err(error) => {
                self.lease.0.busy.store(false, Ordering::Release);
                return Err(error);
            }
        };
        self.queue_ready(packed, until)
    }

    fn set_deadline(&self, until: Instant) {
        let deadline = until.duration_since(self.lease.0.start).as_nanos() as u64;
        self.lease.0.deadline.store(deadline, Ordering::Release);
    }

    fn queue_ready(&self, packed: Arc<CpuFrame>, until: Instant) -> io::Result<Pending> {
        let (done, reply) = mpsc::sync_channel(1);
        if self
            .submit
            .try_send(Job {
                frame: packed,
                done,
            })
            .is_err()
        {
            self.lease.stop();
            self.lease.0.busy.store(false, Ordering::Release);
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        Ok(Pending {
            reply,
            until,
            lease: self.lease.clone(),
            consumed: false,
        })
    }

    /// Install a named hook for this exact desktop PLAY and application.
    /// Only packed CPU BGRA frames are eligible; all other frames continue untouched.
    pub fn attach_desktop(
        self,
        hooks: &mut EncoderHooks,
        app_id: u32,
        session_id: u64,
        generation: u64,
        timeout: Duration,
    ) -> io::Result<()> {
        if self.source != Source::Desktop
            || self.access == Access::Generate
            || app_id != self.app_id
            || session_id != self.session_id
            || generation != self.generation
            || timeout.is_zero()
            || timeout > MAX_WAIT
            || !self.lease.active()
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let logger =
            crate::diagnostic_logger(self.lease.owner().ok_or(io::ErrorKind::PermissionDenied)?);
        let mut warned = false;
        hooks.push_named("signed-cpu-processor", move |mut input, next, _decision| {
            let result = match &mut input {
                EncoderFrame::Cpu(frame) => self.process_checked(frame, timeout),
                _ => Err(io::ErrorKind::InvalidInput.into()),
            };
            if let Err(error) = result
                && !warned
            {
                warned = true;
                let reason = match error.kind() {
                    io::ErrorKind::InvalidInput => {
                        "Frame format differs from the reviewed CPU source"
                    }
                    _ => "The processor did not return an eligible result before its deadline",
                };
                let _ = logger.log_warning(
                    "Signed CPU hook skipped",
                    reason,
                    "The next hook receives the unchanged frame.",
                );
            }
            next.call(input)
        });
        Ok(())
    }

    /// Process a frame in place. On timeout, denial, or worker failure the
    /// caller's frame remains unchanged. Read access never replaces input.
    pub fn process_current(&self, frame: &mut CpuFrame, timeout: Duration) -> bool {
        self.process_checked(frame, timeout).unwrap_or(false)
    }

    fn process_checked(&self, frame: &mut CpuFrame, timeout: Duration) -> io::Result<bool> {
        if self.access == Access::Generate || !self.format.accepts(frame) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let report = self
            .queue_frame(frame, self.access == Access::Write, timeout)?
            .wait()?;
        if report.decision.disposition() != streaming_host_sdk::outcome::Disposition::Fulfilled {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if self.access == Access::Read {
            return Ok(false);
        }
        let output = report.result.ok_or(io::ErrorKind::InvalidData)?;
        if output.sequence != frame.sequence || output.timestamp_ns != frame.timestamp_ns {
            return Err(io::ErrorKind::InvalidData.into());
        }
        *frame = output;
        Ok(true)
    }

    /// Generate a frame without accepting input pixels. Only Generate access
    /// can use this path; sequence and timestamp are host supplied.
    pub fn generate(
        &self,
        sequence: u64,
        timestamp_ns: u64,
        timeout: Duration,
    ) -> io::Result<Pending> {
        if self.access != Access::Generate
            || timeout.is_zero()
            || timeout > MAX_WAIT
            || !self.lease.active()
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if self.lease.0.busy.swap(true, Ordering::AcqRel) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let until = Instant::now() + timeout;
        self.set_deadline(until);
        let len = match self.format.byte_count() {
            Ok(len) => len,
            Err(error) => {
                self.lease.0.busy.store(false, Ordering::Release);
                return Err(error);
            }
        };
        let mut bytes = Vec::new();
        if bytes.try_reserve_exact(len).is_err() {
            self.lease.0.busy.store(false, Ordering::Release);
            return Err(io::ErrorKind::OutOfMemory.into());
        }
        bytes.resize(len, 0);
        let frame = CpuFrame {
            width: self.format.width,
            height: self.format.height,
            format: streaming_host_sdk::encoder::PixelFormat::Bgra8,
            color: None,
            sequence,
            timestamp_ns,
            bytes,
            planes: vec![CpuPlane {
                offset: 0,
                stride: self.format.width as usize * 4,
            }],
        };
        self.queue_ready(Arc::new(frame), until)
    }
}

fn packed_frame(frame: &CpuFrame, format: Format, zero: bool) -> io::Result<CpuFrame> {
    let len = format.byte_count()?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(len)
        .map_err(|_| io::ErrorKind::OutOfMemory)?;
    if zero {
        bytes.resize(len, 0);
    } else {
        let stride = format.width as usize * 4;
        let plane = frame.plane_bytes(0).ok_or(io::ErrorKind::InvalidInput)?;
        for row in plane.chunks(frame.planes[0].stride) {
            bytes.extend_from_slice(&row[..stride]);
        }
    }
    Ok(CpuFrame {
        width: frame.width,
        height: frame.height,
        format: frame.format,
        color: frame.color,
        sequence: frame.sequence,
        timestamp_ns: frame.timestamp_ns,
        bytes,
        planes: vec![CpuPlane {
            offset: 0,
            stride: format.width as usize * 4,
        }],
    })
}
impl Drop for Processor {
    fn drop(&mut self) {
        self.lease.stop();
    }
}

/// Dropping an unconsumed request cancels delivery and retires the worker.
/// A new source or a cancelled worker always needs a new authorized launch.
pub struct Pending {
    reply: Receiver<Report>,
    lease: Lease,
    until: Instant,
    consumed: bool,
}
impl Pending {
    fn finish(&mut self, result: Report) -> Report {
        self.consumed = true;
        let live = self.lease.refresh() && Instant::now() < self.until;
        if !live || result.is_err() {
            self.lease.stop();
        }
        self.lease.0.busy.store(false, Ordering::Release);
        if !live {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        result
    }
    /// Never waits for the worker. If a result is ready, revalidate the
    /// durable approval before delivering it. Use a processing thread.
    pub fn try_take(&mut self) -> Option<Report> {
        if self.consumed {
            return None;
        }
        match self.reply.try_recv() {
            Ok(reply) => Some(self.finish(reply)),
            Err(TryRecvError::Empty) if self.lease.active() && Instant::now() < self.until => None,
            _ => Some(self.finish(Err(io::ErrorKind::BrokenPipe.into()))),
        }
    }
    /// Blocking control-thread convenience. Never wait on a real-time thread.
    pub fn wait(mut self) -> Report {
        if self.consumed {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let reply = self
            .reply
            .recv_timeout(self.until.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()));
        self.finish(reply)
    }
}
impl Drop for Pending {
    fn drop(&mut self) {
        if !self.consumed {
            self.lease.stop();
        }
    }
}
