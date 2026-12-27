//! The provider and its scope never leave their owner thread. The one-shot
//! rendezvous shares just this attempt's three cancellation flags.
use super::*;
use std::{
    collections::{HashMap, hash_map::Entry},
    sync::{LazyLock, Mutex, Weak, atomic::Ordering},
};

pub(super) type Key = [u8; 32];
static WAITING: LazyLock<Mutex<HashMap<Key, Weak<Signal>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

struct Signal {
    request: LaunchRequest,
    cancelled: Arc<AtomicBool>,
    stopping: Arc<AtomicBool>,
}

pub(super) struct Attempt {
    signal: Arc<Signal>,
    ticket: Option<Key>,
}

impl Attempt {
    pub(super) fn new(app_id: u32) -> Self {
        let cancelled = Arc::new(AtomicBool::new(false));
        let stopping = Arc::new(AtomicBool::new(false));
        let request = LaunchRequest::new(app_id, cancelled.clone()).with_stopping(stopping.clone());
        Self {
            signal: Arc::new(Signal {
                request,
                cancelled,
                stopping,
            }),
            ticket: None,
        }
    }

    pub(super) fn publish(&mut self) -> Result<Vec<u8>> {
        let mut key = [0; 32];
        getrandom::fill(&mut key).map_err(Error::failed)?;
        let mut waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner());
        let Entry::Vacant(slot) = waiting.entry(key) else {
            return Err(Error::failed("application controller unavailable"));
        };
        slot.insert(Arc::downgrade(&self.signal));
        self.ticket = Some(key);
        drop(waiting);
        json(serde_json::json!({"controller":key}))
    }

    pub(super) fn request(&self) -> &LaunchRequest {
        &self.signal.request
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        self.request().cancel_attempt();
        if let Some(key) = self.ticket.take() {
            let mut waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner());
            if waiting
                .get(&key)
                .is_some_and(|entry| entry.as_ptr() == Arc::as_ptr(&self.signal))
            {
                waiting.remove(&key);
            }
        }
    }
}

struct Controller(Weak<Signal>);

pub(super) fn attach(key: Key) -> Result<Box<dyn Endpoint>> {
    let signal = WAITING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key)
        .ok_or_else(|| Error::invalid("unknown or expired application controller"))?;
    Ok(Box::new(Controller(signal)))
}

impl Endpoint for Controller {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        parse::<Empty>(input)?;
        let signal = self
            .0
            .upgrade()
            .ok_or_else(|| Error::invalid("launch attempt retired"))?;
        match method {
            "cancel_attempt" => signal.request.cancel_attempt(),
            "cancel_session" => signal.cancelled.store(true, Ordering::Release),
            "stop" => signal.stopping.store(true, Ordering::Release),
            "is_cancelled" => {}
            _ => return Err(Error::unsupported()),
        }
        json(signal.request.is_cancelled())
    }
}
