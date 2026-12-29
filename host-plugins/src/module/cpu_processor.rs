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
    encoder::CpuFrame,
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
        let role = format!(
            "CPU processor v1 · {} · {} {} · app {} session {} PLAY {} · {}x{} BGRA8 full sRGB · capacity 1",
            self.application,
            source,
            self.resource,
            self.app_id,
            self.session_id,
            self.generation,
            self.format.width,
            self.format.height,
        );
        Ok(Deployment::new(role, account).requiring_user(OPERATION))
    }

    /// Register for a separate operator decision. Starts no process.
    pub fn review(&self, module: &VerifiedModule, db: &Database) -> Result<Review, Error> {
        self.deployment(module, WorkerAccount::select(self.account)?)?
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
        let logger = crate::diagnostic_logger(module.owner());
        let start = || -> Result<Processor, Error> {
            let account = WorkerAccount::select(self.account)?;
            let policy = self.deployment(module, account)?;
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
                            let report = channel.process(&job.frame)?;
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
}
impl Processor {
    pub fn submit(&self, frame: Arc<CpuFrame>, timeout: Duration) -> io::Result<Pending> {
        if !self.format.accepts(&frame) || timeout.is_zero() || timeout > MAX_WAIT {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if !self.lease.active() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if self.lease.0.busy.swap(true, Ordering::AcqRel) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let until = Instant::now() + timeout;
        let deadline = until.duration_since(self.lease.0.start).as_nanos() as u64;
        self.lease.0.deadline.store(deadline, Ordering::Release);
        let (done, reply) = mpsc::sync_channel(1);
        if self.submit.try_send(Job { frame, done }).is_err() {
            self.lease.stop();
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        Ok(Pending {
            reply,
            until,
            lease: self.lease.clone(),
            consumed: false,
        })
    }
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
