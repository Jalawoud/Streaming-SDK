//! A hosted language can finish all calls into its runtime before unloading
//! it. Admission and retirement use the same lock. Foreign code never runs
//! under that lock and a nested call on the same thread cannot self-wait.
use crate::common::{Error, Result};
use std::{
    cell::Cell,
    collections::HashMap,
    ffi::c_void,
    sync::{Arc, Condvar, Mutex, Once, Weak},
    thread::{ThreadId, current},
};

#[derive(Default)]
struct Admissions {
    retired: bool,
    resources: usize,
    active: HashMap<ThreadId, usize>,
    retained: HashMap<usize, Arc<Retained>>,
}

#[derive(Default)]
struct Gate {
    state: Mutex<Admissions>,
    drained: Condvar,
}

#[derive(Default, Clone)]
pub(crate) struct Runtime(Arc<Gate>);

// A separate grant confers retirement authority. Supplying a registration
// token when opening a bridge never gives it control over its caller.
#[derive(Default, Clone)]
pub(crate) struct Control(pub Runtime);

pub(crate) struct Permit<'a>(&'a Gate, ThreadId);

impl Runtime {
    pub(crate) fn enter(&self) -> Result<Permit<'_>> {
        let mut state = self.0.state.lock().map_err(Error::failed)?;
        if state.retired {
            return Err(Error::failed("callback runtime retired"));
        }
        let id = current().id();
        *state.active.entry(id).or_default() += 1;
        Ok(Permit(&self.0, id))
    }
}

// Resources have real storage behind them. Even shutdown cannot discard a
// native owner's final release. Refuse retirement until they all finish.
pub(crate) struct Reservation(Arc<Gate>);
impl Drop for Reservation {
    fn drop(&mut self) {
        self.0
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .resources -= 1;
    }
}

#[derive(Default, Clone)]
pub(crate) struct Runtimes(Vec<Runtime>);

thread_local! {
    static RELEASING: Cell<bool> = const { Cell::new(false) };
}

// All the gates for one peer own the same release. The first gate to
// retire it runs the callback. A concurrent shutdown waits for that callback
// to return before reporting success. Weak references avoid owner cycles.
pub(crate) struct Retained {
    gates: Vec<Weak<Gate>>,
    released: Once,
    context: *mut c_void,
    release: crate::Lifetime,
}

// SAFETY: streaming_peer requires cross-thread lifetime callbacks, and the
// registration stays pinned until release consumes it exactly once.
unsafe impl Send for Retained {}
unsafe impl Sync for Retained {}

impl Retained {
    pub(crate) fn finish(self: &Arc<Self>) {
        self.released.call_once(|| {
            let _scope = crate::suspend();
            let was_releasing = RELEASING.replace(true);
            unsafe { (self.release)(self.context) };
            RELEASING.set(was_releasing);
            for gate in &self.gates {
                if let Some(gate) = gate.upgrade() {
                    let mut state = gate.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.retained.remove(&(Arc::as_ptr(self) as usize));
                }
            }
        });
    }
}

impl Runtimes {
    // Caller holds permits through retention and tracking. Retirement must
    // drain these permits before taking its final snapshot of registered peers.
    pub(crate) fn track(
        &self,
        context: *mut c_void,
        release: crate::Lifetime,
    ) -> Option<Arc<Retained>> {
        if self.0.is_empty() {
            return None;
        }
        let tracked = Arc::new(Retained {
            gates: self.0.iter().map(|r| Arc::downgrade(&r.0)).collect(),
            released: Once::new(),
            context,
            release,
        });
        for gate in &self.0 {
            let mut state = gate.0.state.lock().unwrap_or_else(|e| e.into_inner());
            state
                .retained
                .insert(Arc::as_ptr(&tracked) as usize, tracked.clone());
        }
        Some(tracked)
    }
    pub(crate) fn add(&mut self, runtime: &Runtime) -> Result<()> {
        if self.0.iter().any(|r| Arc::ptr_eq(&r.0, &runtime.0)) {
            return Err(Error::invalid("duplicate callback runtime"));
        }
        self.0.push(runtime.clone());
        Ok(())
    }
    pub(crate) fn enter(&self) -> Result<Vec<Permit<'_>>> {
        self.0.iter().map(Runtime::enter).collect()
    }
    pub(crate) fn reserve(&self) -> Result<Vec<Reservation>> {
        self.0
            .iter()
            .map(|runtime| {
                let mut state = runtime.0.state.lock().map_err(Error::failed)?;
                if state.retired {
                    return Err(Error::failed("callback runtime retired"));
                }
                state.resources += 1;
                Ok(Reservation(runtime.0.clone()))
            })
            .collect()
    }
}

impl Control {
    pub(crate) fn retire(&self) -> Result<()> {
        let gate = &self.0.0;
        let mut state = gate.state.lock().map_err(Error::failed)?;
        if RELEASING.get() || state.active.contains_key(&current().id()) {
            return Err(Error {
                code: 4,
                message: "cannot retire a runtime from its own callback".into(),
            });
        }
        if state.resources != 0 {
            return Err(Error {
                code: 4,
                message: "release native resources before runtime retirement".into(),
            });
        }
        state.retired = true;
        while !state.active.is_empty() {
            state = gate.drained.wait(state).map_err(Error::failed)?;
        }
        let retained = state.retained.values().cloned().collect::<Vec<_>>();
        drop(state);
        for registration in retained {
            registration.finish();
        }
        Ok(())
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(depth) = state.active.get_mut(&self.1) {
            *depth -= 1;
            if *depth == 0 {
                state.active.remove(&self.1);
                if state.active.is_empty() && state.retired {
                    self.0.drained.notify_all();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, thread};

    #[test]
    fn shutdown_is_one_way_and_drains_every_nested_callback() {
        let owner = Control::default();
        let runtime = owner.0.clone();
        let first = runtime.enter().unwrap();
        let second = runtime.enter().unwrap();
        assert_eq!(owner.retire().unwrap_err().code, 4);
        let (tx, rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            owner.retire().unwrap();
            owner.retire().unwrap();
            tx.send(()).unwrap();
        });
        while runtime.enter().is_ok() {
            thread::yield_now();
        }
        drop(second);
        assert!(rx.try_recv().is_err());
        drop(first);
        worker.join().unwrap();
        rx.recv().unwrap();
        assert!(runtime.enter().is_err());
    }
}
