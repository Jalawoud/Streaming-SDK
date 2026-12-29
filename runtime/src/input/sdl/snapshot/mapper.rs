//! One bounded mailbox in each direction. No SDL reference, controller
//! handle, UI pointer or thread-local input state enters the mapper thread.
use super::{Approval, Controllers, Instance, LIMIT, Pad, PadSnapshot, Result};
use crate::{input::profile::Lease, plugins::native::Factory};
use std::{
    sync::{Arc, Condvar, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

const LANES: usize = 4 * LIMIT; // standard motors, trigger motors, accelerometer, gyro
const MAX_AGE: Duration = Duration::from_millis(50);

// Only a validated, unactivated snapshot factory may change threads. The
// public contract allows inspection before moving the table to its activation
// thread. Its open, callbacks, close and module teardown all happen there.
struct Prepared(Factory<Controllers>);
// SAFETY: constructed only after maps_snapshots() identifies the device-free
// table. Its isolated host proxy owns a synchronized process channel. A native
// package has explicitly accepted the same thread contract. In particular
// no live Instance or device-owning legacy factory is transferred.
unsafe impl Send for Prepared {}
impl Prepared {
    fn activate(self) -> Result<Instance<Controllers>> {
        self.0.controllers()
    }
}

#[derive(Default, Copy, Clone, PartialEq, Eq)]
pub(super) struct Scope {
    pub tokens: [u32; LIMIT],
    pub approved: u16,
    pub focused: bool,
}

#[derive(Copy, Clone)]
pub(super) struct Action {
    pub slot: u8,
    pub token: u32,
    pub kind: u32,
    pub values: [u16; 2],
    pub duration: u16,
    issued: Instant,
}

impl Action {
    pub fn new(slot: usize, token: u32, kind: u32, values: [u16; 2], duration: u16) -> Self {
        Self {
            slot: slot as u8,
            token,
            kind,
            values,
            duration,
            issued: Instant::now(),
        }
    }
    fn lane(&self) -> usize {
        4 * usize::from(self.slot)
            + match self.kind {
                2 => 1,
                6 => 1 + usize::from(self.values[0]),
                _ => 0,
            }
    }
    pub fn current(&self) -> bool {
        self.issued.elapsed() <= MAX_AGE
    }
}

struct Frame {
    sequence: u64,
    time: Instant,
    count: usize,
    samples: [PadSnapshot; LIMIT],
}

struct Answer {
    time: Instant,
    states: [Pad; LIMIT],
}

struct Mailbox {
    scope: Scope,
    generation: u64,
    frame: Option<Frame>,
    answer: Option<Answer>,
    effects: [Option<Action>; LANES],
    decisions: [Option<Action>; LANES],
    revisions: [u64; LANES],
    remote: [Option<Instant>; LIMIT],
    stopping: bool,
    error: Option<String>,
}

impl Mailbox {
    fn new() -> Self {
        Self {
            scope: Scope::default(),
            generation: 0,
            frame: None,
            answer: None,
            effects: [None; LANES],
            decisions: [None; LANES],
            revisions: [0; LANES],
            remote: [None; LIMIT],
            stopping: false,
            error: None,
        }
    }
    fn valid(&self, frame: &Frame) -> bool {
        !self.stopping && self.generation == frame.sequence && frame.time.elapsed() <= MAX_AGE
    }
    fn update(&mut self, scope: Scope) {
        if self.scope != scope {
            self.scope = scope;
            self.generation = self.generation.wrapping_add(1);
            self.frame = None;
            self.answer = None;
            self.effects.fill(None);
            self.decisions.fill(None);
            self.revisions.fill(0);
            self.remote.fill(None);
        }
    }
}

struct Shared {
    mailbox: Mutex<Mailbox>,
    ready: Condvar,
}

impl Shared {
    fn serve(&self, mut provider: Instance<Controllers>, lease: Option<Lease>) -> Result<()> {
        loop {
            let (frame, actions, revisions) = {
                let mut q = self.mailbox.lock().unwrap();
                while q.frame.is_none() && !q.stopping {
                    q = self.ready.wait(q).unwrap();
                }
                if q.stopping {
                    return Ok(());
                }
                let frame = q.frame.take().expect("queued sample");
                let actions = q.effects;
                q.effects.fill(None);
                (frame, actions, q.revisions)
            };
            let mut dispatch = || -> Result<()> {
                if !self.mailbox.lock().unwrap().valid(&frame) {
                    return Ok(());
                }
                let mut answer = Answer {
                    time: frame.time,
                    states: [Pad::default(); LIMIT],
                };
                provider.map_pads(
                    &frame.samples[..frame.count],
                    &mut answer.states[..frame.count],
                )?;
                {
                    let mut q = self.mailbox.lock().unwrap();
                    if !q.valid(&frame) {
                        return Ok(());
                    }
                    q.answer = Some(answer);
                }
                for action in actions.into_iter().flatten() {
                    let lane = action.lane();
                    let valid = |q: &Mailbox| {
                        q.valid(&frame)
                            && action.current()
                            && q.revisions[lane] == revisions[lane]
                            && q.scope.focused
                            && q.scope.approved & (1 << action.slot) != 0
                            && q.scope.tokens[usize::from(action.slot)] == action.token
                    };
                    if !valid(&self.mailbox.lock().unwrap()) {
                        continue;
                    }
                    if provider.feedback_at(
                        action.token,
                        action.slot,
                        action.kind,
                        action.values,
                        action.duration,
                    ) {
                        let mut q = self.mailbox.lock().unwrap();
                        if valid(&q) {
                            q.decisions[lane] = Some(action);
                        }
                    }
                }
                Ok(())
            };
            match &lease {
                Some(lease) => lease.dispatch(dispatch)?,
                None => dispatch()?,
            }
        }
    }
}

pub(super) struct Mapper {
    shared: Arc<Shared>,
    worker: Option<thread::JoinHandle<()>>,
    pub approval: Option<Approval>,
}

impl Mapper {
    #[cfg(all(test, any(target_os = "linux", all(windows, target_env = "gnu"))))]
    pub fn measure(&mut self, mut batch: [PadSnapshot; LIMIT]) {
        let mut submit = Vec::with_capacity(500);
        let mut complete = Vec::with_capacity(500);
        for id in 1..=500 {
            batch[0].lx = id;
            let start = Instant::now();
            self.submit(batch, 2);
            submit.push(start.elapsed().as_nanos());
            while start.elapsed() <= MAX_AGE {
                if self
                    .shared
                    .mailbox
                    .lock()
                    .unwrap()
                    .answer
                    .as_ref()
                    .is_some_and(|a| a.states[0].lx == id)
                {
                    complete.push(start.elapsed().as_nanos());
                    break;
                }
                std::thread::yield_now();
            }
        }
        assert!(!complete.is_empty());
        submit.sort_unstable();
        complete.sort_unstable();
        println!(
            "controller mailbox n=2 bytes={} submissions=500 completed={} submit_p50_ns={} submit_p95_ns={} response_p50_ns={} response_p95_ns={}",
            std::mem::size_of::<Shared>(),
            complete.len(),
            submit[249],
            submit[474],
            complete[(complete.len() - 1) / 2],
            complete[(complete.len() - 1) * 95 / 100]
        );
    }

    pub fn open(factory: Factory<Controllers>, lease: Option<Lease>) -> Result<Self> {
        if !factory.maps_snapshots() {
            return Err("expected a controller snapshot provider".into());
        }
        let prepared = Prepared(factory);
        let shared = Arc::new(Shared {
            mailbox: Mutex::new(Mailbox::new()),
            ready: Condvar::new(),
        });
        let queue = shared.clone();
        let (opened, activated) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("controller-map".into())
            .spawn(move || {
                let provider = match prepared.activate() {
                    Ok(instance) => instance,
                    Err(e) => {
                        let _ = opened.send(Err(e));
                        return;
                    }
                };
                if opened.send(Ok(Approval::for_source(&provider))).is_err() {
                    return;
                }
                if let Err(error) = queue.serve(provider, lease) {
                    queue.mailbox.lock().unwrap().error = Some(error.to_string());
                }
            })?;
        // Startup precedes the input loop. Subsequent samples never wait on
        // another process, a provider callback or a filesystem operation.
        let approval = activated.recv()??;
        Ok(Self {
            shared,
            worker: Some(worker),
            approval,
        })
    }

    pub fn scope(&mut self, scope: Scope) -> Result<()> {
        let mut q = self.shared.mailbox.lock().unwrap();
        q.update(scope);
        if let Some(error) = q.error.as_ref() {
            return Err(error.clone().into());
        }
        if self
            .worker
            .as_ref()
            .is_none_or(thread::JoinHandle::is_finished)
        {
            return Err("controller mapper stopped".into());
        }
        Ok(())
    }

    pub fn propose(&mut self, action: Action) {
        let mut q = self.shared.mailbox.lock().unwrap();
        let slot = usize::from(action.slot);
        if action.kind == 5 && q.remote[slot].is_some_and(|at| at.elapsed() <= MAX_AGE) {
            return; // a short local pulse cannot replace a pending remote effect
        }
        if action.kind == 1 {
            q.remote[slot] = Some(action.issued);
        }
        let lane = action.lane();
        q.revisions[lane] = q.revisions[lane].wrapping_add(1);
        q.effects[lane] = Some(action);
        q.decisions[lane] = None;
    }

    pub fn decisions(&mut self) -> [Option<Action>; LANES] {
        let mut q = self.shared.mailbox.lock().unwrap();
        std::mem::replace(&mut q.decisions, [None; LANES])
    }

    pub fn submit(&mut self, samples: [PadSnapshot; LIMIT], count: usize) -> [Pad; LIMIT] {
        let mut q = self.shared.mailbox.lock().unwrap();
        let sequence = q.generation;
        q.frame = Some(Frame {
            sequence,
            time: Instant::now(),
            count,
            samples,
        });
        let result = q
            .answer
            .as_ref()
            .filter(|answer| answer.time.elapsed() <= MAX_AGE)
            .map_or([Pad::default(); LIMIT], |answer| answer.states);
        drop(q);
        self.shared.ready.notify_one();
        result
    }
}

impl Drop for Mapper {
    fn drop(&mut self) {
        {
            let mut q = self.shared.mailbox.lock().unwrap();
            q.stopping = true;
            q.frame = None;
            q.effects.fill(None);
        }
        self.shared.ready.notify_one();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
