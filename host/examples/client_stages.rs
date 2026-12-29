//! Observe the last 64 request stages without recording a device identity,
//! credentials, request paths or payloads. This listener has no veto.
//! The hook only acknowledges queueing. Storage runs separately and can
//! lag or drop an entry on overload, write failure or worker shutdown.
//! Host tests compare these records to the trusted callbacks for each request.
#[cfg(any(target_os = "linux", windows))]
mod stages {
    use std::sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{SyncSender, sync_channel},
    };
    use streaming_host_sdk::{
        client::{
            hooks::{Advice, Event, Listener, Stage},
            worker,
        },
        logging::{FailureAction, Logger, Warning},
        outcome::Decision,
        state::{Change, StateStore},
    };

    struct Recent {
        cursor: AtomicU64,
        queue: SyncSender<Change>,
    }

    impl Listener for Recent {
        fn event(&self, event: &Event, logger: &Logger, decision: &mut Decision) -> Advice {
            let index = self.cursor.fetch_add(1, Ordering::Relaxed);
            let projection = (
                index,
                event.request_id,
                event.stage,
                &event.operation,
                event.encrypted,
                event.device.is_some(),
                event.connected,
                event.app_id,
                event.outcome,
            );
            let queued = serde_json::to_vec(&projection).is_ok_and(|value| {
                self.queue
                    .try_send(Change::Put {
                        key: format!("recent/{}", index % 64),
                        value,
                    })
                    .is_ok()
            });
            if queued {
                decision.fulfill(Advice::default())
            } else {
                *decision = Decision::explained(
                    logger,
                    Warning::new(
                        "Request stage unavailable",
                        "The bounded queue could not accept an observation",
                        "The recent activity view omits this stage",
                    )
                    .for_operation(event.stage.hook().name(), FailureAction::Degrade),
                );
                Advice::default()
            }
        }
    }

    pub fn run() -> Result<(), Box<dyn std::error::Error>> {
        let store = streaming_host_sdk::state::worker::private()?;
        let (queue, pending) = sync_channel(64);
        let persist = std::thread::Builder::new()
            .name("recent-stages".into())
            .spawn(move || {
                while let Ok(first) = pending.recv() {
                    let mut batch = vec![first];
                    batch.extend(pending.try_iter().take(63));
                    if store.apply(&[], &batch).is_err() {
                        let _ = streaming_host_sdk::logging::worker::logger().record_warning(
                            Warning::new(
                                "Activity history incomplete",
                                "The private store could not confirm the last update",
                                "The recent view may omit requests",
                            )
                            .for_operation("activity.save", FailureAction::Degrade),
                        );
                        break;
                    }
                }
            })?;
        let listener = Recent {
            cursor: AtomicU64::new(0),
            queue,
        };
        let served = worker::listener("example.stages", Stage::ALL, listener)?.publish();
        persist
            .join()
            .map_err(|_| "Failed to stop activity writer")?;
        served?;
        Ok(())
    }
}

#[cfg(any(target_os = "linux", windows))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    stages::run()
}

#[cfg(not(any(target_os = "linux", windows)))]
fn main() -> Result<(), &'static str> {
    Err("The example needs Linux or Windows isolated private storage")
}
