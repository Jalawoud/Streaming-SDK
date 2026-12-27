//! Explicit trusted-host opt-in. A process has a single SDK recorder.
//! Keep the bounded receiver alive between readers so a second native host
//! handle can resume without reinstalling or replacing the host's recorder.
use crate::common::*;
use host::trace::{self, Event, Outcome, Track};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::Receiver,
    },
    time::Instant,
};

struct Feed {
    capacity: usize,
    events: Receiver<Event>,
    dropped: Arc<AtomicU64>,
    epoch: Instant,
}

static FEED: Mutex<Option<Feed>> = Mutex::new(None);
pub(super) struct Reader(Option<Feed>);

impl Reader {
    pub(super) fn acquire(capacity: usize) -> Result<Self> {
        if !(1..=65536).contains(&capacity) {
            return Err(Error::invalid("trace capacity out of bounds"));
        }
        let mut slot = FEED
            .lock()
            .map_err(|_| Error::failed("recorder unavailable"))?;
        if let Some(feed) = slot.as_ref() {
            if feed.capacity != capacity {
                return Err(Error::invalid("recorder capacity is fixed"));
            }
            return Ok(Self(slot.take()));
        }
        let epoch = Instant::now();
        let (events, dropped) = trace::install(capacity)
            .ok_or_else(|| Error::failed("the process recorder is already in use"))?;
        Ok(Self(Some(Feed {
            capacity,
            events,
            dropped,
            epoch,
        })))
    }

    pub(super) fn read(&self) -> Result<Vec<u8>> {
        let feed = self
            .0
            .as_ref()
            .ok_or_else(|| Error::failed("missing recorder"))?;
        let events: Vec<_> = feed
            .events
            .try_iter()
            .take(256)
            .map(|event| encode(feed.epoch, event))
            .collect();
        json(json!({"events":events,"dropped":feed.dropped.load(Ordering::Acquire)}))
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        if let Ok(mut slot) = FEED.lock() {
            *slot = self.0.take();
        }
    }
}

fn encode(epoch: Instant, event: Event) -> Value {
    let time = |at: Instant| {
        at.saturating_duration_since(epoch)
            .as_nanos()
            .min(u64::MAX as u128) as u64
    };
    match event {
        Event::Queued {
            id,
            parent,
            flow,
            instance,
            plugin,
            operation,
            track,
            budget,
            at,
            terminal_lost,
        } => {
            let track = match track {
                Track::Plugin => "plugin",
                Track::Video => "video",
                Track::Input => "input",
            };
            json!({"kind":"queued","id":id,"parent":parent,"flow":flow,"instance":instance,"plugin":&*plugin,
                "operation":&*operation,"track":track,"budget_ns":budget.as_nanos().min(u64::MAX as u128) as u64,
                "at_ns":time(at),"terminal_lost":terminal_lost.load(Ordering::Acquire)})
        }
        Event::Started { id, at } => json!({"kind":"started","id":id,"at_ns":time(at)}),
        Event::Stage { id, name, at } => {
            json!({"kind":"stage","id":id,"name":name,"at_ns":time(at)})
        }
        Event::WorkerStage {
            instance,
            plugin,
            name,
            at,
        } => {
            json!({"kind":"worker_stage","instance":instance,"plugin":&*plugin,"name":name,"at_ns":time(at)})
        }
        Event::Finished { id, at, outcome } => {
            let outcome = outcome_name(outcome);
            json!({"kind":"finished","id":id,"outcome":outcome,"at_ns":time(at)})
        }
        Event::Warning { action, notice, at } => {
            json!({"kind":"warning","action":action,"plugin":&*notice.plugin,"level":notice.level,
            "message":notice.message,"operation":notice.operation,"reason":notice.reason,"outcome":notice.outcome,
            "audit_id":notice.audit_id,"at_ns":time(at)})
        }
    }
}

pub(super) fn outcome_name(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Completed => "completed",
        Outcome::Failed => "failed",
        Outcome::Idle => "idle",
        Outcome::Interrupted => "interrupted",
        Outcome::TimedOut => "timed_out",
        Outcome::Discarded => "discarded",
        Outcome::Replaced => "replaced",
        Outcome::Busy => "busy",
    }
}
