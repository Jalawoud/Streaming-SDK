//! The worker watchdog kills blocked startup, writes and reads independently
//! of the provider. Only this thread touches the database or worker pipes.
use super::{
    Activation, Arc, Error, Launch, Source, StreamInfo,
    hooks::{Counts, Job, Lease, slots},
};
use std::{
    io::{self, Write},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{Receiver, RecvTimeoutError, SyncSender},
    },
    time::{Duration, Instant},
};
use streaming_host_sdk::{
    lifecycle::Cancellation,
    logging::Logger,
    session::media_copy::{Channel, Receipt},
};
use streaming_sandbox::{
    Sandbox, Snapshot, Supervision, WorkerProcess,
    unit::{Consent, Member, TrustUnit},
};

const START: Duration = Duration::from_secs(3);
const ACK: Duration = Duration::from_millis(250);
const AGE: Duration = Duration::from_millis(100);

// The durable approvals and the trusted desktop are checked before each
// sample. Check the hot cancellation gates on every pipe write too. This
// limits a write already in progress if a large frame stalls mid-transfer.
struct CheckedWrites<W, F> {
    inner: W,
    live: F,
}

impl<W: Write, F: Fn() -> bool> Write for CheckedWrites<W, F> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if !(self.live)() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.inner.write(&bytes[..bytes.len().min(64 << 10)])
    }

    fn flush(&mut self) -> io::Result<()> {
        if !(self.live)() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.inner.flush()
    }
}

#[derive(Clone)]
struct Approval {
    observer: Activation,
    adapter: Activation,
    started: Instant,
    due_ms: Arc<AtomicU64>,
}

impl Approval {
    fn now(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    fn arm(&self, duration: Duration) {
        self.due_ms
            .store(self.now() + duration.as_millis() as u64, Ordering::Release);
    }

    fn received(&self) -> Result<(), Error> {
        if !self.active() {
            return Err("media observer expired".into());
        }
        self.due_ms.store(u64::MAX, Ordering::Release);
        Ok(())
    }
}

impl Supervision for Approval {
    fn snapshot(&self) -> Snapshot<'_> {
        self.observer.snapshot()
    }
    fn owner(&self) -> Option<&str> {
        self.observer.owner()
    }
    fn active(&self) -> bool {
        self.observer.active()
            && self.adapter.active()
            && self.now() < self.due_ms.load(Ordering::Acquire)
    }
    fn refresh(&self) -> bool {
        self.active() && self.observer.refresh() && self.adapter.refresh() && self.active()
    }
    fn confirm(&self) {
        self.observer.confirm();
        self.adapter.confirm();
    }
    fn stop(&self) {
        self.observer.stop();
        self.adapter.stop();
    }
}

fn spawn(launch: Launch) -> Result<(Approval, WorkerProcess<Approval>), Error> {
    let grants = Approval {
        observer: launch.member,
        adapter: launch.adapter,
        started: Instant::now(),
        due_ms: Arc::new(AtomicU64::new(u64::MAX)),
    };
    let member = Member {
        approval: grants.clone(),
        image: &launch.library.artifact,
        authority: &launch.authority,
    };
    let mut sandbox = Sandbox::supervised(
        launch.library.owner(),
        &launch.worker.artifact,
        grants.clone(),
    );
    // Windows revalidates that the caller supplied no alternate account.
    // On Linux pin the UID/GID chosen at review, even when it was implicit.
    sandbox.account = cfg!(target_os = "linux").then_some(launch.account);
    sandbox.reuse = launch.library.worker_reuse();
    // A copy grant does not authorize reflection of arbitrary worker-supplied
    // payloads in application logs. Emit only host-computed statuses below.
    sandbox.logger = Logger::new(|_| Ok(()));
    sandbox.stage_trust_unit(TrustUnit::review(vec![member], Consent::Alone)?)?;
    let process = sandbox.spawn_piped()?;
    Ok((grants, process))
}

pub(super) fn run(
    launch: Launch,
    source: Source,
    info: StreamInfo,
    cancel: Cancellation,
    counts: Arc<Counts>,
    lease: Lease,
    (pending, release): (Receiver<Job>, SyncSender<Vec<u8>>),
) {
    let logger = crate::diagnostic_logger(launch.library.owner());
    // Report the host operation, never the worker's error or a media sample.
    let mut failure = "The trusted media source was unavailable";
    let serve = || -> Result<(), Error> {
        // Capture can finish opening after the encoder hook is installed.
        // Never send stream metadata before the trusted source is live.
        let started = Instant::now();
        while !lease.live.load(Ordering::Acquire) {
            if cancel.is_cancelled() {
                return Ok(());
            }
            if started.elapsed() >= START {
                return Err("media source timeout".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let live = || !cancel.is_cancelled() && lease.live.load(Ordering::Acquire);
        let eligible = || live() && (lease.eligible)() && live();
        if !eligible() {
            return Err("unavailable media source".into());
        }
        failure = "The signed adapter or library could not start in the restricted worker";
        let (approval, mut child) = spawn(launch)?;
        let (read, write) = child.take_pipes().ok_or("missing media pipe")?;
        failure = "The grants or source changed while starting the media observer";
        if !approval.refresh() || !eligible() {
            return Err("media source changed".into());
        }
        approval.arm(START);
        let write = CheckedWrites {
            inner: write,
            live: || live() && approval.active(),
        };
        failure = "The media worker could not confirm its source and protocol in time";
        let mut channel = Channel::open(read, write, source, info)?;
        approval.received()?;
        child.confirm();
        failure = "The host could not allocate the bounded copy buffers";
        for _ in 0..slots(source) {
            let mut data = Vec::new();
            data.try_reserve_exact(source.limit())?;
            data.resize(source.limit(), 0);
            data.clear();
            if release.try_send(data).is_err() {
                return Ok(());
            }
        }
        failure = "The grants or source changed while starting the media observer";
        if approval.refresh() && eligible() {
            counts.ready.store(true, Ordering::Release);
        } else {
            return Err("source changed during startup".into());
        }
        while live() && approval.active() {
            let job = match pending.recv_timeout(Duration::from_millis(20)) {
                Ok(job) => job,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            // This is the last authorization before disclosure. Never flush
            // queued bytes after cancellation, timeout or permission change.
            if !approval.refresh() || !eligible() {
                counts.stale.fetch_add(1, Ordering::Relaxed);
                break;
            }
            if job.at.elapsed() > AGE {
                counts.stale.fetch_add(1, Ordering::Relaxed);
            } else {
                failure = "The media worker stopped or did not acknowledge a sample in time";
                approval.arm(ACK);
                let receipt = channel.deliver(job.sample, &job.data)?;
                approval.received()?;
                if receipt == Receipt::Failed {
                    failure = "The media worker rejected an observation";
                    return Err("observer rejected a sample".into());
                }
                if receipt != Receipt::Fulfilled
                    && counts.changed.fetch_add(1, Ordering::Relaxed) == 0
                {
                    let _ = logger.log_warning(
                        "Media observation changed",
                        "The worker reported fallback or degradation",
                        "The stream continues with its original media",
                    );
                }
                counts
                    .delivery_ns
                    .fetch_add(job.at.elapsed().as_nanos() as u64, Ordering::Relaxed);
                counts.delivered.fetch_add(1, Ordering::Release);
            }
            if release.try_send(job.data).is_err() {
                break;
            }
        }
        counts.ready.store(false, Ordering::Release);
        failure = "The media worker closed unsuccessfully";
        drop(channel);
        let status = child.retire(true);
        if status.is_some_and(|s| !s.success()) {
            return Err("observer closed unsuccessfully".into());
        }
        Ok(())
    };
    let result = serve();
    counts.ready.store(false, Ordering::Release);
    if result.is_err() && !cancel.is_cancelled() {
        counts.failed.store(true, Ordering::Release);
        let _ = logger.log_warning(
            "Isolated media observer retired",
            failure,
            "Streaming continues without this observer. Review before reactivation",
        );
    }
    // Close the queue before reporting retirement. The producer never joins
    // this thread or waits on child teardown.
    drop((pending, release));
    counts.retired.store(true, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn cancellation_stops_the_rest_of_a_large_body() {
        let open = Cell::new(true);
        let mut pipe = CheckedWrites {
            inner: Vec::new(),
            live: || open.replace(false),
        };
        let bytes = vec![7; 256 << 10];
        assert_eq!(
            pipe.write_all(&bytes).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(pipe.inner.len(), 64 << 10);
        assert!(pipe.flush().is_err());
    }
}
