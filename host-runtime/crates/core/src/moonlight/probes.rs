//! Own discovery threads until host shutdown. Native codec calls may still be
//! inside the driver when the HTTP and RTSP listeners have already closed.
use std::{
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub(super) struct Probes {
    stopping: Arc<AtomicBool>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

impl Probes {
    pub(super) fn new(stopping: Arc<AtomicBool>) -> Self {
        Self {
            stopping,
            workers: Mutex::default(),
        }
    }

    pub(super) fn spawn(
        &self,
        name: &str,
        run: impl FnOnce(&AtomicBool) + Send + 'static,
    ) -> io::Result<bool> {
        let mut workers = self.workers.lock().unwrap_or_else(|e| e.into_inner());
        // Check admission under the same lock as retirement so a late
        // discovery request cannot detach a worker after shutdown.
        if self.stopping.load(Ordering::Acquire) {
            return Ok(false);
        }
        workers.retain(|worker| !worker.is_finished());
        let stopping = self.stopping.clone();
        workers.push(thread::Builder::new().name(name.into()).spawn(move || {
            run(&stopping);
        })?);
        Ok(true)
    }

    pub(super) fn retire(&self, budget: Duration) -> bool {
        let deadline = Instant::now() + budget;
        self.stopping.store(true, Ordering::Release);
        let workers = std::mem::take(&mut *self.workers.lock().unwrap_or_else(|e| e.into_inner()));
        if workers.is_empty() {
            return true;
        }
        // Join off the lifecycle thread. A blocked driver or thread-local
        // destructor must not make process shutdown wait indefinitely.
        let (send, done) = mpsc::channel();
        thread::Builder::new()
            .name("codec-probe-retirement".into())
            .spawn(move || {
                for worker in workers {
                    let _ = worker.join();
                }
                let _ = send.send(());
            })
            .is_ok()
            && done
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shutdown_retires_all_discovery_workers_and_rejects_late_probes() {
        let probes = Probes::new(Arc::default());
        let (send, done) = mpsc::channel();
        for name in ["standard", "pyrowave"] {
            let send = send.clone();
            assert!(
                probes
                    .spawn(name, move |stop| {
                        while !stop.load(Ordering::Acquire) {
                            thread::yield_now();
                        }
                        send.send(()).unwrap();
                    })
                    .unwrap()
            );
        }
        assert!(probes.retire(Duration::from_secs(2)));
        assert_eq!(done.try_iter().count(), 2);
        assert!(!probes.spawn("late", |_| unreachable!()).unwrap());
    }

    #[test]
    fn stalled_probe_does_not_block_shutdown() {
        let probes = Probes::new(Arc::default());
        let (release, blocked) = mpsc::channel();
        let (send, done) = mpsc::channel();
        probes
            .spawn("stalled", move |_| {
                let _ = blocked.recv_timeout(Duration::from_secs(5));
                send.send(()).unwrap();
            })
            .unwrap();
        assert!(!probes.retire(Duration::from_millis(20)));
        release.send(()).unwrap();
        done.recv_timeout(Duration::from_secs(2)).unwrap();
    }
}
