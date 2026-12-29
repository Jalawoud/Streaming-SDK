//! Private, bounded per-activation state. Never use a worker-selected
//! directory. The host's persistent StateStore API is a separate capability.
use super::*;
use crate::broker::Endpoint;
use streaming_sandbox::protocol::state::{
    Change, Check, StateError, StateResult, StateStore, validate_batch, validate_key,
};

pub(super) struct Private {
    endpoint: Arc<Endpoint>,
    data: Mutex<BTreeMap<String, Vec<u8>>>,
}
impl Private {
    pub fn new(endpoint: Arc<Endpoint>) -> Self {
        Self {
            endpoint,
            data: Mutex::default(),
        }
    }
    fn check(&self) -> StateResult<()> {
        self.endpoint
            .private_state()
            .then_some(())
            .ok_or(StateError::Unavailable)
    }
}
impl StateStore for Private {
    fn get(&self, key: &str) -> StateResult<Option<Vec<u8>>> {
        validate_key(key, false)?;
        let data = self.data.lock().map_err(|_| StateError::Unavailable)?;
        self.check()?;
        Ok(data.get(key).cloned())
    }
    fn list(&self, prefix: &str) -> StateResult<Vec<String>> {
        validate_key(prefix, true)?;
        let data = self.data.lock().map_err(|_| StateError::Unavailable)?;
        self.check()?;
        Ok(data
            .keys()
            .filter(|key| key.starts_with(prefix))
            .cloned()
            .collect())
    }
    fn apply(&self, checks: &[Check], changes: &[Change]) -> StateResult<()> {
        validate_batch(checks, changes)?;
        let mut data = self.data.lock().map_err(|_| StateError::Unavailable)?;
        self.check()?;
        if checks
            .iter()
            .any(|c| data.get(&c.key) != c.expected.as_ref())
        {
            return Err(StateError::Conflict);
        }
        let mut next = data.clone();
        for change in changes {
            match change {
                Change::Put { key, value } => {
                    next.insert(key.clone(), value.clone());
                }
                Change::Delete { key } => {
                    next.remove(key);
                }
            }
        }
        if next.len() > 128 || next.iter().map(|(k, v)| k.len() + v.len()).sum::<usize>() > 1 << 20
        {
            return Err(StateError::LimitExceeded);
        }
        self.check()?;
        *data = next;
        Ok(())
    }
}
