use super::*;
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
#[cfg(windows)]
#[path = "windows.rs"]
mod platform;
pub(super) use platform::spawn;
#[cfg(windows)]
use std::io::{PipeReader as ChildStdout, PipeWriter as ChildStdin};
use std::{
    io::BufReader,
    process::ExitStatus,
    sync::Mutex,
    sync::mpsc::{self, Receiver, Sender},
    thread::{self, JoinHandle},
    time::Instant,
};
#[cfg(target_os = "linux")]
use std::{
    net::Shutdown,
    process::{Child, ChildStdin, ChildStdout},
};
#[cfg(all(test, target_os = "linux"))]
use std::{path::Path, process::Command};
use streaming_host_sdk::lifecycle::{CLEANUP_GRACE, CleanupFailure, ResourceClaim, warn_within};
#[cfg(all(test, target_os = "linux"))]
use streaming_host_sdk::logging::worker::forward;
use streaming_host_sdk::logging::worker::forward_with_stages;
use streaming_host_sdk::trace::{Outcome, Trace};
#[cfg(windows)]
use streaming_worker_windows::Child;

type Reap = (Child, ResourceClaim, Vec<(&'static str, JoinHandle<()>)>);

/// Owns the child and its supervised resources. Dropping this handle starts
/// retirement. A successful spawn does not confirm the worker's protocol.
#[must_use = "dropping this handle retires the worker"]
pub struct WorkerProcess<A: Supervision> {
    pub trace: Trace,
    pub(super) stdin: Option<ChildStdin>,
    pub(super) stdout: Option<ChildStdout>,
    owner: Option<Owner>,
    watch: Option<Watch<A>>,
}

// Exactly one party can take this instance for retirement. Moving Child and
// its claim together keeps a late revocation from touching a replacement.
struct Owner {
    #[cfg(target_os = "linux")]
    channels: Vec<(&'static str, UnixStream, JoinHandle<()>)>,
    #[cfg(windows)]
    channels: Vec<(&'static str, JoinHandle<()>)>,
    child: Child,
    media_revocation: Option<Box<dyn FnOnce() -> Option<std::io::ErrorKind> + Send>>,
    claim: ResourceClaim,
    reaper: Sender<Reap>,
    finished: Receiver<()>,
    logger: Logger,
    broker_only: bool,
}

struct Watch<A: Supervision> {
    activation: A,
    membership: Option<unit::Membership>,
    slot: Arc<Mutex<Slot>>,
}

#[derive(Default)]
struct Slot {
    owner: Option<Owner>,
    // Supervision may reap a worker between its last reply and retire().
    // Keep only the observed status for the original handle, under the
    // same lock as the transfer of responsibility for cleanup.
    observed_exit: Option<ExitStatus>,
}

impl<A: Supervision> Watch<A> {
    // Start supervision before spawning a worker or transferring any grants.
    // A failed launch drops this slot and the background reader stops.
    fn start(
        activation: A,
        trace: Trace,
        membership: Option<unit::Membership>,
    ) -> std::io::Result<Self> {
        let watch = Self {
            activation: activation.clone(),
            membership: membership.clone(),
            slot: Arc::default(),
        };
        let pending = Arc::downgrade(&watch.slot);
        // Query the durable policy only on this thread, never while holding
        // the ownership lock. Local decisions also close broker gates directly.
        thread::Builder::new()
            .name("plugin-permissions".into())
            .spawn(move || {
                while pending.strong_count() != 0 {
                    let revoked = !activation.refresh()
                        || membership.as_ref().is_some_and(|unit| !unit.refresh());
                    let Some(slot) = pending.upgrade() else { break };
                    let retired = {
                        let mut current = slot.lock().unwrap_or_else(|e| e.into_inner());
                        // A dead provider may still have a published endpoint.
                        // Retire its claim even if nobody calls it again.
                        let exited = if revoked {
                            None
                        } else {
                            current
                                .owner
                                .as_mut()
                                .and_then(|o| o.child.try_wait().ok().flatten())
                        };
                        if revoked || exited.is_some() {
                            current.observed_exit = exited;
                            activation.stop();
                            current.owner.take()
                        } else {
                            None
                        }
                    };
                    drop(slot);
                    if let Some(owner) = retired {
                        owner.retire_by(&trace, !revoked, Instant::now() + CLEANUP_GRACE, revoked);
                        break;
                    }
                    if revoked {
                        break;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            })?;
        Ok(watch)
    }
}

fn cleanup_warning(logger: &Logger, reason: impl Into<String>) {
    CleanupFailure::new(reason).warn(
        logger,
        "Worker cleanup was incomplete",
        "The host continues teardown and may start another provider.",
    );
}

// Linux ties --die-with-parent to the spawning thread. A transient setup
// thread can hand a live provider to a different session owner. Spawn on
// the reaper itself so the sandbox stays tied to its full host lifetime.
// Collect the process before waiting for any stalled diagnostic channel.
fn start_reaper(
    log: Logger,
    diagnostics: JoinHandle<()>,
    spawn: impl FnOnce() -> std::io::Result<Child> + Send + 'static,
) -> std::io::Result<(Child, Sender<Reap>, Receiver<()>)> {
    let (started, child) = mpsc::sync_channel(0);
    let (reaper, retiring) = mpsc::channel::<Reap>();
    let (done, finished) = mpsc::channel();
    thread::Builder::new()
        .name("plugin-reaper".into())
        .spawn(move || {
            if let Err(mpsc::SendError(result)) = started.send(spawn()) {
                if let Ok(mut child) = result {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                return;
            }
            if let Ok((mut child, claim, channels)) = retiring.recv() {
                match child.wait() {
                    Ok(_) => claim.confirm_release(),
                    Err(e) => cleanup_warning(
                        &log,
                        format!("Reaping the worker process failed ({})", e.kind()),
                    ),
                }
                if diagnostics.join().is_err() {
                    cleanup_warning(
                        &log,
                        "The worker diagnostic thread panicked during teardown",
                    );
                }
                for (name, channel) in channels {
                    if channel.join().is_err() {
                        cleanup_warning(
                            &log,
                            format!("The worker {name} channel thread panicked during teardown"),
                        );
                    }
                }
            }
            let _ = done.send(());
        })?;
    let child = child
        .recv()
        .map_err(|_| std::io::Error::other("Worker owner stopped during startup"))??;
    Ok((child, reaper, finished))
}

fn exit_by(child: &mut Child, deadline: Instant) -> std::io::Result<Option<ExitStatus>> {
    loop {
        if let Some(exit) = child.try_wait()? {
            return Ok(Some(exit));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        thread::sleep(remaining.min(Duration::from_millis(2)));
    }
}

impl<A: Supervision> WorkerProcess<A> {
    #[cfg(windows)]
    pub fn duplicate_draw_texture(
        &self,
        source: std::os::windows::io::BorrowedHandle<'_>,
    ) -> std::io::Result<usize> {
        self.duplicate_media_surface(source)
    }

    /// Duplicate only host-created media surfaces into this worker. The
    /// caller reduces a filter input to FILE_MAP_READ before transfer.
    #[cfg(windows)]
    pub fn duplicate_media_surface(
        &self,
        source: std::os::windows::io::BorrowedHandle<'_>,
    ) -> std::io::Result<usize> {
        let watch = self.watch.as_ref().ok_or(std::io::ErrorKind::BrokenPipe)?;
        let slot = watch.slot.lock().unwrap_or_else(|e| e.into_inner());
        let owner = slot
            .owner
            .as_ref()
            .filter(|_| self.active())
            .ok_or(std::io::ErrorKind::BrokenPipe)?;
        owner.child.duplicate_media_surface(source)
    }

    /// Take the private pipes created by Sandbox::spawn_piped.
    pub fn take_pipes(&mut self) -> Option<(ChildStdout, ChildStdin)> {
        Some((self.stdout.take()?, self.stdin.take()?))
    }

    /// Some is an observed process exit. Cleanup faults are diagnostics only.
    pub fn retire(&mut self, report_exit: bool) -> Option<ExitStatus> {
        self.retire_by(report_exit, Instant::now() + CLEANUP_GRACE)
    }

    pub fn retire_by(&mut self, report_exit: bool, deadline: Instant) -> Option<ExitStatus> {
        let revoked = !self.active();
        drop(self.stdin.take());
        drop(self.stdout.take());
        let owner = if let Some(watch) = self.watch.take() {
            watch.activation.stop();
            let mut slot = watch.slot.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(status) = slot.observed_exit.take() {
                return Some(status);
            }
            slot.owner.take()
        } else {
            self.owner.take()
        }?;
        owner.retire_by(&self.trace, report_exit && !revoked, deadline, revoked)
    }

    pub fn confirm(&self) {
        if let Some(watch) = &self.watch {
            watch.activation.confirm();
        }
    }
    pub fn active(&self) -> bool {
        self.owner.is_some()
            || self.watch.as_ref().is_some_and(|watch| {
                watch.activation.active()
                    && watch
                        .membership
                        .as_ref()
                        .is_none_or(unit::Membership::active)
            })
    }

    pub fn activation(&self) -> Option<A> {
        self.watch.as_ref().map(|watch| watch.activation.clone())
    }

    #[cfg(target_os = "linux")]
    fn new(trace: Trace, mut owner: Owner) -> Self {
        Self {
            trace,
            stdin: owner.child.stdin.take(),
            stdout: owner.child.stdout.take(),
            owner: Some(owner),
            watch: None,
        }
    }

    #[cfg(all(feature = "test-support", target_os = "linux"))]
    pub fn test_media(
        &mut self,
        socket: UnixStream,
        thread: JoinHandle<()>,
        retire: impl FnOnce() -> Option<std::io::ErrorKind> + Send + 'static,
    ) {
        let owner = self.owner.as_mut().expect("unsupervised test process");
        owner.media_revocation = Some(Box::new(retire));
        owner.channels.push(("media", socket, thread));
    }

    #[cfg(all(feature = "test-support", target_os = "linux"))]
    pub fn test_child(child: Child) -> Self {
        let logger = Logger::stderr("test worker");
        let (child, reaper, finished) =
            start_reaper(logger.clone(), thread::spawn(|| {}), move || Ok(child)).unwrap();
        Self::new(
            Trace::default(),
            Owner {
                child,
                channels: Vec::new(),
                media_revocation: None,
                claim: ResourceReuse::Independent.claim(&logger).unwrap(),
                reaper,
                finished,
                logger,
                broker_only: false,
            },
        )
    }
}

impl Owner {
    fn retire_by(
        mut self,
        trace: &Trace,
        report_exit: bool,
        deadline: Instant,
        revoked: bool,
    ) -> Option<ExitStatus> {
        let mut child = self.child;
        let retiring = trace.action(
            "worker.cleanup",
            deadline.saturating_duration_since(Instant::now()),
        );
        let _scope = retiring.enter();
        let media_error = self.media_revocation.take().and_then(|revoke| revoke());
        // Reserve the tail of the same budget for diagnostics and reaping.
        let exit_deadline = deadline - Duration::from_millis(25);
        let warn = |reason: String| {
            warn_within(
                &self.logger,
                reason,
                "Worker cleanup was incomplete",
                "The host continues teardown and may start another provider.",
                deadline.saturating_duration_since(Instant::now()),
            )
        };
        if revoked {
            // The exact child has not been reaped or handed to anyone else.
            if let Err(e) = child.kill() {
                warn(format!("Stopping the revoked worker failed ({})", e.kind()));
            }
            warn_within(
                &self.logger,
                "The activation is no longer approved or its policy could not be verified",
                "Worker permissions withdrawn",
                "This worker is retiring. Independent routes remain available.",
                Duration::ZERO,
            );
        }
        #[cfg(windows)]
        let channels = std::mem::take(&mut self.channels);
        #[cfg(target_os = "linux")]
        let channels = self
            .channels
            .drain(..)
            .map(|(name, socket, thread)| {
                if let Err(e) = socket.shutdown(Shutdown::Both)
                    && e.kind() != std::io::ErrorKind::NotConnected
                {
                    warn(format!(
                        "Closing the worker {name} channel failed ({})",
                        e.kind()
                    ));
                }
                (name, thread)
            })
            .collect();
        if let Some(kind) = media_error {
            warn(format!("Revoking worker media sockets failed ({kind})"));
        }
        let observed = exit_by(&mut child, exit_deadline)
            .map_err(|e| format!("Checking worker exit failed ({})", e.kind()))
            .and_then(|exit| {
                exit.ok_or_else(|| {
                    "The worker did not exit within its shutdown deadline".to_owned()
                })
            });
        let exit = match observed {
            Ok(exit) => Some(exit),
            Err(reason) => {
                if let Err(e) = child.kill() {
                    warn(format!("Stopping the worker failed ({})", e.kind()));
                }
                warn(reason);
                // Reap a promptly killed process even if its diagnostic sink is stalled.
                // The reaper retains ownership if the kernel needs longer.
                if let Err(e) = exit_by(&mut child, deadline) {
                    warn(format!(
                        "Checking the stopped process failed ({})",
                        e.kind()
                    ));
                }
                None
            }
        };
        // The dedicated reaper owns the final wait, independently of diagnostics
        // and channel joins, even after our deadline.
        if self.reaper.send((child, self.claim, channels)).is_err() {
            warn("The worker reaper exited prematurely".into());
        } else if self
            .finished
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .is_err()
            && exit.is_some()
        {
            warn("The worker exited but its host channels did not finish within the shutdown deadline".into());
        }
        if report_exit
            && let Some(status) = exit
            && !status.success()
        {
            // The numeric exit code is also chosen by the worker.
            warn(if self.broker_only {
                "The retiring provider exited unsuccessfully".into()
            } else {
                format!("The retiring provider exited with {status}")
            });
        }
        retiring.finish(if exit.is_some() {
            Outcome::Completed
        } else {
            Outcome::TimedOut
        });
        exit
    }
}

impl<A: Supervision> Drop for WorkerProcess<A> {
    fn drop(&mut self) {
        self.retire(true);
    }
}

fn start<A: Supervision>(
    module: Image<'_>,
    trace: Trace,
    activation: Option<A>,
    mut host: impl std::io::Read + Send + 'static,
    launch: impl FnOnce() -> std::io::Result<Child> + Send + 'static,
) -> Result<(WorkerProcess<A>, Option<Watch<A>>), Error> {
    let logger = module.logger;
    let log = logger.clone();
    let stage_trace = trace.clone();
    let broker_only = module.broker_only;
    // Drain stderr through graceful exit independently of process reaping.
    let diagnostics_thread = thread::Builder::new()
        .name("plugin-log".into())
        .spawn(move || {
            let forwarded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if broker_only {
                    // File and media bytes may appear even in valid records,
                    // stage labels, omission counts or claimed audit IDs.
                    // Do not parse them or feed any sink, including tracing.
                    return std::io::copy(&mut host, &mut std::io::sink()).map(|_| ());
                }
                forward_with_stages(BufReader::new(host), &log, |name, omitted| {
                    stage_trace.worker_stage(name, omitted)
                })
            }));
            match forwarded {
                // A worker can exit without consuming an optional descriptor.
                // Unix then reports reset on the shared diagnostic socket after its last record.
                Ok(Ok(())) => (),
                Ok(Err(e)) if e.kind() == std::io::ErrorKind::ConnectionReset => (),
                Ok(Err(e)) => cleanup_warning(
                    &log,
                    format!("Reading worker diagnostics failed ({})", e.kind()),
                ),
                Err(_) => cleanup_warning(&log, "The worker diagnostic reader panicked"),
            }
        })?;
    let membership = module.unit.as_ref().map(|unit| unit.membership.clone());
    let watch = activation
        .clone()
        .map(|approved| Watch::start(approved, trace.clone(), membership.clone()))
        .transpose()
        .inspect_err(|error| {
            let _ = logger.log_warning(
                "Could not supervise worker permissions",
                &format!("The policy watcher could not start ({})", error.kind()),
                "This worker will not launch. Other providers remain available.",
            );
        })?;
    let reuse = module.reuse;
    let claim = reuse
        .claim(&logger)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::WouldBlock, error))?;
    if activation.as_ref().is_some_and(|a| !a.refresh())
        || membership.as_ref().is_some_and(|unit| !unit.refresh())
    {
        claim.confirm_release();
        return Err("worker approval was withdrawn before launch".into());
    }
    let permit = activation.clone();
    let (child, reaper, finished) =
        match start_reaper(logger.clone(), diagnostics_thread, move || {
            if permit.as_ref().is_some_and(|a| !a.active())
                || membership.as_ref().is_some_and(|unit| !unit.active())
            {
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
            launch()
        }) {
            Ok(owner) => owner,
            Err(error) => {
                // No process ever received the reserved resources.
                claim.confirm_release();
                return Err(error.into());
            }
        };

    let owner = Owner {
        child,
        media_revocation: None,
        channels: Vec::new(),
        claim,
        reaper,
        finished,
        logger,
        broker_only,
    };
    #[cfg(target_os = "linux")]
    let process = WorkerProcess::new(trace, owner);
    #[cfg(windows)]
    let process = WorkerProcess {
        trace,
        owner: Some(owner),
        watch: None,
        stdin: None,
        stdout: None,
    };
    Ok((process, watch))
}
fn supervise<A: Supervision>(
    mut process: WorkerProcess<A>,
    watch: Option<Watch<A>>,
) -> Result<WorkerProcess<A>, Error> {
    if let Some(watch) = watch {
        // Revocation during startup can invalidate the grant before there is
        // an owner to take. In that case Drop immediately retires this child.
        watch.slot.lock().unwrap_or_else(|e| e.into_inner()).owner = process.owner.take();
        process.watch = Some(watch);
        if !process.active() {
            return Err("Worker approval was withdrawn during startup".into());
        }
    }
    Ok(process)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::sync::Condvar;
    use streaming_host_sdk::logging::{Failure, FailureAction};

    #[test]
    fn final_handoff_reaps_an_exited_child_while_diagnostic_sink_is_blocked() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let (entered, blocked) = mpsc::channel();
        let logger = Logger::new({
            let gate = gate.clone();
            move |_| {
                let _ = entered.send(());
                let (lock, wake) = &*gate;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = wake.wait(released).unwrap();
                }
                Ok(())
            }
        });
        let event = Failure::new("cleanup", FailureAction::Degrade, "test warning");
        let mut wire = serde_json::to_vec(&event).unwrap();
        wire.push(b'\n');
        let diagnostic_log = logger.clone();
        let diagnostics = thread::spawn(move || {
            forward(BufReader::new(wire.as_slice()), &diagnostic_log).unwrap();
        });
        blocked.recv_timeout(Duration::from_secs(2)).unwrap();
        let claim = ResourceReuse::Independent.claim(&logger).unwrap();
        let (child, reaper, finished) =
            start_reaper(logger, diagnostics, || Command::new("/bin/true").spawn()).unwrap();
        let proc_path = format!("/proc/{}/stat", child.id());
        let deadline = Instant::now() + Duration::from_secs(2);
        // Confirm the child has exited without collecting it with try_wait.
        loop {
            let stat = std::fs::read_to_string(&proc_path).unwrap();
            if stat.rsplit_once(") ").unwrap().1.starts_with('Z') {
                break;
            }
            assert!(Instant::now() < deadline, "child did not exit");
            thread::sleep(Duration::from_millis(2));
        }
        reaper.send((child, claim, Vec::new())).unwrap();
        while Path::new(&proc_path).exists() {
            assert!(Instant::now() < deadline, "child was not reaped");
            thread::sleep(Duration::from_millis(2));
        }
        assert!(
            finished.try_recv().is_err(),
            "diagnostic sink should still be blocked"
        );
        let (lock, wake) = &*gate;
        *lock.lock().unwrap() = true;
        wake.notify_one();
        finished.recv_timeout(Duration::from_secs(2)).unwrap();
    }
}
