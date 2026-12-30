//! Session-local pacing control. Playback reads only atomics; the viewer hook
//! writes after the current launcher confirms a value inside the approved range.
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

const UNSET: u64 = u64::MAX;

pub(crate) struct Horizon {
    min: u64,
    max: u64,
    initial: Option<u64>,
    preferred: AtomicU64,
    owner: Mutex<u64>,
    next_owner: AtomicU64,
}

pub(crate) struct Lease {
    control: Arc<Horizon>,
    owner: u64,
}

impl Horizon {
    pub(crate) fn new(min: u64, max: u64, preferred: Option<u64>) -> Option<Self> {
        if min > max || max > 25_000 || preferred.is_some_and(|v| !(min..=max).contains(&v)) {
            return None;
        }
        Some(Self {
            min,
            max,
            initial: preferred,
            preferred: AtomicU64::new(preferred.unwrap_or(UNSET)),
            owner: Mutex::new(0),
            next_owner: AtomicU64::new(1),
        })
    }

    pub(crate) fn range(&self) -> (u64, u64) {
        (self.min, self.max)
    }

    pub(crate) fn preferred(&self) -> Option<u64> {
        let value = self.preferred.load(Ordering::Acquire);
        (value != UNSET).then_some(value)
    }

    pub(crate) fn approve(self: &Arc<Self>, value: u64) -> Option<Lease> {
        if !(self.min..=self.max).contains(&value) {
            return None;
        }
        let owner = self.next_owner.fetch_add(1, Ordering::Relaxed).max(1);
        let Ok(mut active) = self.owner.lock() else {
            return None;
        };
        *active = owner;
        self.preferred.store(value, Ordering::Release);
        Some(Lease {
            control: self.clone(),
            owner,
        })
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Ok(mut active) = self.control.owner.lock()
            && *active == self.owner
        {
            *active = 0;
            self.control
                .preferred
                .store(self.control.initial.unwrap_or(UNSET), Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updates_stay_inside_the_reviewed_range() {
        let control = Arc::new(Horizon::new(2_000, 20_000, Some(8_000)).unwrap());
        assert_eq!(control.range(), (2_000, 20_000));
        assert_eq!(control.preferred(), Some(8_000));
        assert!(control.clone().approve(1_999).is_none());
        assert!(control.clone().approve(20_001).is_none());
        assert_eq!(control.preferred(), Some(8_000));
        let first = control.clone().approve(12_000).unwrap();
        assert_eq!(control.preferred(), Some(12_000));
        let second = control.clone().approve(15_000).unwrap();
        drop(first);
        assert_eq!(control.preferred(), Some(15_000));
        drop(second);
        assert_eq!(control.preferred(), Some(8_000));
        assert!(Horizon::new(0, 25_001, None).is_none());
    }
}
