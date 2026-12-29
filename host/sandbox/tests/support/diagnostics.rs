//! Real stderr transport, including worker stages that bypass a log sink.
use std::{
    io::{self, Read, Write},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::Receiver,
    },
    time::{Duration, Instant},
};
use streaming_host_sdk::{
    logging::{Failure, FailureAction, worker},
    trace::{self, Event},
};
use streaming_sandbox::Error;

const MARKER: &str = "fixture.private";

pub fn emit() -> io::Result<()> {
    let log = worker::logger();
    log.info(MARKER)?;
    log.record(Failure::new(MARKER, FailureAction::Degrade, MARKER).with_audit_id(941))?;
    log.log_warning(MARKER, MARKER, MARKER)?;
    log.warn(MARKER)?;
    let mut stream = io::stderr().lock();
    writeln!(stream, r#"{{"trace_stage":"{MARKER}","omitted":17}}"#)?;
    // More than a pipe buffer, without a delimiter. Even the discarding
    // reader must continue draining for the worker to reach its first reply.
    io::copy(&mut io::repeat(b'x').take(1024 * 1024), &mut stream)?;
    Ok(())
}

pub struct Capture {
    events: Receiver<Event>,
    dropped: Arc<AtomicU64>,
}

impl Capture {
    pub fn start() -> Self {
        let (events, dropped) = trace::install(1024).unwrap();
        Self { events, dropped }
    }

    pub fn check(self, timeout: Duration) -> Result<(), Error> {
        let deadline = Instant::now() + timeout;
        let mut stages = 0;
        let mut records = 0;
        let mut launches = 0;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(left)? {
                Event::WorkerStage { plugin, name, .. } if name == MARKER => {
                    assert_eq!(&*plugin, "encoder");
                    stages += 1;
                }
                Event::Warning { notice, .. } if notice.message == MARKER => {
                    assert_eq!(&*notice.plugin, "encoder");
                    records += 1;
                }
                Event::Queued {
                    plugin, operation, ..
                } if &*plugin != "encoder" && &*operation == "worker.spawn" => {
                    launches += 1;
                }
                Event::Warning { notice, .. }
                    if &*notice.plugin == "failing"
                        && notice.operation.as_deref() == Some("provider.cleanup") =>
                {
                    assert_eq!(
                        notice.reason.as_deref(),
                        Some("The retiring provider exited unsuccessfully")
                    );
                    assert_eq!(notice.audit_id, None);
                    break;
                }
                _ => (),
            }
        }
        assert_eq!((stages, records, launches), (1, 3, 5));
        assert_eq!(self.dropped.load(Ordering::Relaxed), 17);
        println!("Broker-only diagnostic suppression and host lifecycle records passed");
        Ok(())
    }
}
