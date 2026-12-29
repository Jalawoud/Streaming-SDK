//! Each peer gets one supervised process, a private bounded request queue,
//! and a dedicated blocking I/O thread. Expiration retires a stuck process
//! through the supervisor, including when no caller awaits the reply.
use super::*;
use crate::{
    broker::{Connection, Endpoint, Job, Lease},
    review::Unit,
    store::Private,
};
use std::{
    io::{self, Read, Write},
    sync::OnceLock,
    thread,
};
use streaming_sandbox::{
    Sandbox, WorkerProcess,
    unit::{Consent, Member, TrustUnit},
};

struct Duplex<R, W>(R, W);
impl<R: Read, W> Read for Duplex<R, W> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}
impl<R, W: Write> Write for Duplex<R, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.1.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.1.flush()
    }
}

pub(super) struct Process {
    requests: Mutex<Option<mpsc::SyncSender<Job>>>,
    child: OnceLock<Mutex<WorkerProcess<Lease>>>,
}

impl Process {
    pub fn prepare() -> (Self, mpsc::Receiver<Job>) {
        let (requests, queue) = mpsc::sync_channel(QUEUE);
        (
            Self {
                requests: Mutex::new(Some(requests)),
                child: OnceLock::new(),
            },
            queue,
        )
    }

    pub fn submit(&self, job: Job) -> Answer<()> {
        self.requests
            .try_lock()
            .map_err(|_| Fault::Busy)?
            .as_ref()
            .ok_or(Fault::Unavailable)?
            .try_send(job)
            .map_err(|err| match err {
                mpsc::TrySendError::Full(_) => Fault::Busy,
                mpsc::TrySendError::Disconnected(_) => Fault::Unavailable,
            })
    }

    // First stop every intake, then wait at most one shared shutdown
    // budget. The I/O thread drops its pipe writer so idle workers get EOF.
    pub fn close(&self) {
        self.requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }

    pub fn retire(&self, until: Instant) {
        if let Some(child) = self.child.get() {
            child
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retire_by(true, until);
        }
    }

    pub fn launch(
        &self,
        unit: Unit,
        jobs: mpsc::Receiver<Job>,
        endpoint: Arc<Endpoint>,
        connection: Connection,
    ) -> Result<(), Error> {
        let owner = endpoint.lease.owner().ok_or(Fault::Denied)?;
        let mut expected = unit.expected;
        let image = unit.adapter.as_deref().unwrap_or(&unit.members[0].image);
        let mut launch = Sandbox::supervised(owner, image, endpoint.lease.clone());
        launch.resources.scoped_calls = true;
        launch.resources.services = Some(Arc::new(connection));
        if !unit.files.operations().is_empty() {
            launch.resources.files = Some(endpoint.files(unit.files));
        }
        if endpoint.lease.allows_worker("state") {
            launch.resources.state = Some(Arc::new(Private::new(endpoint.clone())));
        }
        if unit.adapter.is_some() {
            let mut consent = Consent::Alone;
            if unit.members.len() > 1 {
                consent = Consent::ShareMemoryDataAndFailure;
            }
            let members = unit
                .members
                .iter()
                .map(|member| Member {
                    approval: member.approval.clone(),
                    image: &member.image,
                    authority: &member.authority,
                })
                .collect();
            launch.stage_trust_unit(TrustUnit::review(members, consent)?)?;
        } else {
            launch.broker_only()?;
        }
        let mut child = launch.spawn_piped()?;
        let (read, write) = child.take_pipes().ok_or(Fault::Unavailable)?;
        let mut wire = Duplex(read, write);
        let (started, status) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("plugin-group".into())
            .spawn(move || {
                // A deserializer error may contain arbitrary worker strings. Only
                // expose a host-selected status to the management interface.
                let result = worker::read_scoped_descriptor(&mut wire)
                    .map_err(|_| Fault::Unavailable)
                    .and_then(|mut actual| {
                        actual.operations.sort();
                        expected.operations.sort();
                        if actual != expected {
                            return Err(Fault::InvalidContract);
                        }
                        Ok(())
                    });
                let ok = result.is_ok();
                if started.send(result).is_err() || !ok {
                    endpoint.lease.stop();
                    return;
                }
                for request in jobs {
                    let report = endpoint.execute(&request, &mut wire);
                    let _ = request.result.send(report);
                    if !endpoint.lease.active() {
                        break;
                    }
                }
            })?;
        status.recv_timeout(MAX_WAIT)??;
        if !child.active() {
            return Err(Fault::Denied.into());
        }
        child.confirm();
        self.child.set(Mutex::new(child)).map_err(|_| Fault::Busy)?;
        Ok(())
    }
}
