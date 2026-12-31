//! Trusted registration of copy eligibility for one PLAY. Hooks may keep a
//! reference while tearing down. Retirement happens before pause notifications.
#[cfg(windows)]
use super::Bindings;
use super::{Pairing, StreamInfo};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

const MAX_ACTIVE: usize = 1024;
type Key = (u64, u64);
type Index = Mutex<BTreeMap<Key, Weak<Source>>>;

#[derive(Default, Clone)]
pub(super) struct Sources(Arc<OnceLock<Index>>);

pub(super) struct Source {
    pub(super) current: Arc<AtomicBool>,
    // Pending sources can activate once. Retire also consumes the opportunity
    // to activate, including when a PLAY is cancelled during capture setup.
    #[cfg(any(windows, test))]
    used: Mutex<bool>,
}

impl Source {
    pub(super) fn new() -> Self {
        Self {
            current: Arc::new(AtomicBool::new(cfg!(target_os = "linux"))),
            #[cfg(any(windows, test))]
            used: Mutex::new(cfg!(target_os = "linux")),
        }
    }

    #[cfg(any(windows, test))]
    fn approve(&self, eligible: bool) {
        let mut used = self.used.lock().unwrap_or_else(|e| e.into_inner());
        if !*used {
            *used = true;
            self.current.store(eligible, Ordering::Release);
        }
    }

    pub(super) fn retire(&self) {
        #[cfg(any(windows, test))]
        {
            *self.used.lock().unwrap_or_else(|e| e.into_inner()) = true;
        }
        self.current.store(false, Ordering::Release);
    }
}

impl Sources {
    pub(super) fn enable(&self) {
        self.0.get_or_init(Default::default);
    }

    pub(super) fn begin(&self, info: &StreamInfo) -> Option<Arc<Source>> {
        let mut entries = self.0.get()?.lock().ok()?;
        entries.retain(|(session, _), old| {
            if *session == info.session_id {
                if let Some(source) = old.upgrade() {
                    source.retire();
                }
                return false;
            }
            old.strong_count() > 0
        });
        if entries.len() >= MAX_ACTIVE {
            return None;
        }
        let source = Arc::new(Source::new());
        entries.insert((info.session_id, info.generation), Arc::downgrade(&source));
        Some(source)
    }
}

impl Pairing {
    /// Install a trusted hook before PLAY. Look up only the StreamInfo the
    /// host gave that hook. Keep the flag in the host, never expose it to a
    /// plugin. A retired or unrecognized session permits no further copies.
    pub fn media_copy_sources(
        &self,
    ) -> impl Fn(&StreamInfo) -> Option<Arc<AtomicBool>> + Clone + Send + Sync + 'static + use<>
    {
        let index = &self.extensions.media_sources.0;
        self.extensions.media_sources.enable();
        let index = Arc::downgrade(index);
        move |info| {
            let index = index.upgrade()?;
            let source = index
                .get()?
                .lock()
                .ok()?
                .get(&(info.session_id, info.generation))?
                .upgrade()?;
            Some(source.current.clone())
        }
    }
}

#[cfg(windows)]
impl Bindings {
    pub(in crate::moonlight) fn begin_desktop_media(&self, ordinary: bool) -> Arc<AtomicBool> {
        let source = self.bound.as_ref().and_then(|b| b.media_source.as_ref());
        let current = if let Some(source) = source {
            source.approve(ordinary && crate::eligible_media_desktop());
            source.current.clone()
        } else {
            Arc::new(AtomicBool::new(ordinary))
        };
        if let Some(bound) = &self.bound {
            bound.processing.captures.bind_desktop(&current);
            bound.processing.pcm.bind_desktop(&current);
            bound.processing.pcm_filter.bind_desktop(&current);
            bound.processing.pads.bind_desktop(&current);
            bound.processing.haptics.bind_desktop(&current);
            bound.processing.observations.bind_desktop(&current);
        }
        current
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eligibility_cannot_be_reactivated_after_pause_or_transition() {
        let source = Source {
            current: Arc::new(AtomicBool::new(false)),
            used: Mutex::new(false),
        };
        source.retire();
        source.approve(true);
        assert!(!source.current.load(Ordering::Acquire));
        for allowed in [false, true] {
            let source = Source {
                current: Arc::new(AtomicBool::new(false)),
                used: Mutex::new(false),
            };
            source.approve(allowed);
            assert_eq!(source.current.load(Ordering::Acquire), allowed);
            source.retire();
            source.approve(true);
            assert!(!source.current.load(Ordering::Acquire));
        }
    }
}
