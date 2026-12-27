//! Queue and transfer real SDK activities without exporting a thread-local guard.
use super::*;
use host::trace::{self, Activity, Entered, Outcome, Track};
use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

const LIMIT: usize = 256;

// All fields are labels, numbers or one SDK diagnostic. Even escaped strings
// fit this envelope. Reject oversized JSON before allocating owned fields.
fn check_request(input: &[u8]) -> Result<()> {
    if input.len() > 8192 {
        return Err(Error::invalid("trace request too large"));
    }
    Ok(())
}

#[derive(Default)]
struct Pending {
    last: u64,
    // A vacant value reserves the slot while another endpoint runs a callback.
    live: HashMap<u64, Option<Activity>>,
}

#[derive(Clone)]
pub(super) struct Activities {
    owner: Arc<str>,
    trace: Trace,
    pending: Arc<Mutex<Pending>>,
}

struct Borrowed<'a> {
    pool: &'a Mutex<Pending>,
    id: u64,
    activity: Activity,
    consumed: bool,
}

impl Borrowed<'_> {
    fn consume(mut self) -> Activity {
        self.consumed = true;
        std::mem::take(&mut self.activity)
    }
}

impl Drop for Borrowed<'_> {
    fn drop(&mut self) {
        let mut pool = self.pool.lock().unwrap_or_else(|e| e.into_inner());
        if self.consumed || std::thread::panicking() {
            pool.live.remove(&self.id);
        } else {
            pool.live
                .insert(self.id, Some(std::mem::take(&mut self.activity)));
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Queue {
    operation: String,
    track: String,
    budget_ns: u64,
    age_ns: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerStage {
    name: Option<String>,
    omitted: u32,
}

fn outcome(name: &str) -> Result<Outcome> {
    match name {
        "completed" => Ok(Outcome::Completed),
        "failed" => Ok(Outcome::Failed),
        "idle" => Ok(Outcome::Idle),
        "interrupted" => Ok(Outcome::Interrupted),
        "timed_out" => Ok(Outcome::TimedOut),
        "discarded" => Ok(Outcome::Discarded),
        "replaced" => Ok(Outcome::Replaced),
        "busy" => Ok(Outcome::Busy),
        _ => Err(Error::invalid("invalid activity outcome")),
    }
}

impl Activities {
    pub(super) fn bind(owner: &str) -> Self {
        Self {
            owner: owner.into(),
            trace: Trace::bind(owner),
            pending: Default::default(),
        }
    }

    pub(super) fn owner(&self) -> &str {
        &self.owner
    }

    pub(super) fn worker_stage(&self, name: Option<String>, omitted: u32) {
        self.trace.worker_stage(name, omitted);
    }

    fn queue(&self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let now = Instant::now();
        let spec: Queue = parse(input)?;
        label(&spec.operation)?;
        let track = match spec.track.as_str() {
            "plugin" => Track::Plugin,
            "video" => Track::Video,
            "input" => Track::Input,
            _ => return Err(Error::invalid("invalid activity track")),
        };
        if spec.age_ns.is_some() != (method == "trace.queue_at") {
            return Err(Error::invalid("age_ns is required only for trace.queue_at"));
        }
        let budget = Duration::from_nanos(spec.budget_ns);
        let mut pool = self.pending.lock().map_err(Error::failed)?;
        if pool.live.len() >= LIMIT {
            return Err(Error::failed("activity pool is full"));
        }
        let id = pool
            .last
            .checked_add(1)
            .ok_or_else(|| Error::failed("activity IDs exhausted"))?;
        let activity = match spec.age_ns {
            Some(age) => {
                let at = now
                    .checked_sub(Duration::from_nanos(age))
                    .ok_or_else(|| Error::invalid("activity time out of range"))?;
                self.trace.queue_at(&spec.operation, track, budget, at)
            }
            None => self.trace.queue(&spec.operation, track, budget),
        };
        pool.last = id;
        pool.live.insert(id, Some(activity));
        json(id)
    }

    fn borrow(&self, id: u64) -> Result<Borrowed<'_>> {
        let mut pool = self.pending.lock().map_err(Error::failed)?;
        let slot = pool
            .live
            .get_mut(&id)
            .ok_or_else(|| Error::invalid("unknown activity"))?;
        let activity = slot.take().ok_or_else(|| Error {
            code: 4,
            message: "activity in use".into(),
        })?;
        Ok(Borrowed {
            pool: &self.pending,
            id,
            activity,
            consumed: false,
        })
    }

    fn invoke(
        &self,
        peer: &Peer,
        callback: &str,
        input: &[u8],
        entered: Entered,
    ) -> Result<Vec<u8>> {
        peer.invoke_scoped(callback, input, |method, args| {
            check_request(args)?;
            match method {
                "trace.mark" => {
                    let name = stage_name(args)?;
                    // The original action callback also supports worker stages
                    // without a local recorder. An inactive handle has no scope.
                    if self.trace.enabled() || callback == "diagnostics.action" {
                        trace::stage_owned(&name);
                    }
                    json(())
                }
                "trace.outcome" => json(recorder::outcome_name(entered.outcome())),
                "trace.observe_outcome" => {
                    let observed = outcome(&parse::<String>(args)?)?;
                    // A disabled trace does not replace an outer thread-local scope.
                    if self.trace.enabled() {
                        trace::observe_outcome(observed);
                    }
                    json(())
                }
                "trace.warning" => sink::warning(self.owner(), args),
                "trace.queue" | "trace.queue_at" => self.queue(method, args),
                _ => Err(Error::unsupported()),
            }
        })
    }

    pub(super) fn call(&self, method: &str, input: &[u8], peer: Option<&Peer>) -> Result<Vec<u8>> {
        check_request(input)?;
        let peer = || peer.ok_or_else(|| Error::invalid("operation requires a peer"));
        match method {
            "trace.enabled" => return json(self.trace.enabled()),
            "trace.mark" => trace::stage_owned(&stage_name(input)?),
            "trace.queue" | "trace.queue_at" => return self.queue(method, input),
            "trace.warning" => return sink::warning(self.owner(), input),
            "trace.stage" => self.worker_stage(Some(stage_name(input)?), 0),
            "trace.worker_stage" => {
                let stage: WorkerStage = parse(input)?;
                if let Some(name) = &stage.name {
                    check_stage(name)?;
                }
                self.worker_stage(stage.name, stage.omitted);
            }
            "trace.action" => {
                let Action {
                    operation,
                    budget_ns,
                } = parse(input)?;
                label(&operation)?;
                let peer = peer()?;
                let activity = self
                    .trace
                    .action(&operation, Duration::from_nanos(budget_ns));
                let entered = activity.enter();
                trace::stage("callback.enter");
                let result = self.invoke(peer, "diagnostics.action", input, entered);
                if self.trace.enabled() {
                    activity.mark("callback.exit");
                } else {
                    trace::stage("callback.exit");
                }
                activity.result(&result);
                return result;
            }
            "activity.enter" | "activity.context" => {
                let peer = peer()?;
                let borrowed = self.borrow(parse(input)?)?;
                let (callback, entered) = if method == "activity.enter" {
                    ("diagnostics.enter", borrowed.activity.enter())
                } else {
                    ("diagnostics.context", borrowed.activity.context())
                };
                let result = self.invoke(peer, callback, input, entered);
                if result.is_err() {
                    borrowed.consume().result(&result);
                }
                return result;
            }
            "activity.mark" => {
                let (id, name): (u64, String) = parse(input)?;
                check_stage(&name)?;
                let borrowed = self.borrow(id)?;
                if self.trace.enabled() {
                    // Activity::mark needs a static str. Scope an owned label to
                    // this activity without leaking the string or emitting Started.
                    let _entered = borrowed.activity.context();
                    trace::stage_owned(&name);
                }
            }
            "activity.finish" => {
                let (id, name): (u64, String) = parse(input)?;
                let outcome = outcome(&name)?;
                self.borrow(id)?.consume().finish(outcome);
            }
            "activity.result" => {
                let (id, success): (u64, bool) = parse(input)?;
                self.borrow(id)?
                    .consume()
                    .result(&success.then_some(()).ok_or(()));
            }
            "activity.drop" => drop(self.borrow(parse(input)?)?.consume()),
            _ => return Err(Error::unsupported()),
        }
        json(())
    }
}
