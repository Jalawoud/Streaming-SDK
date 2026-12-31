//! Session-local navigation. Button observation and whole-pad capture
//! are separately approved extensions of the original semantic route.
use super::*;
use crate::desktop::Panel;
use std::sync::{Weak, atomic::AtomicBool};

const OPEN: u32 = 0x8010; // Start + Y. Independent of disconnect and stats.
const BUTTONS: [(u32, &str); 6] = [
    (1, "up"),
    (2, "down"),
    (4, "left"),
    (8, "right"),
    (0x1000, "select"),
    (0x2000, "back"),
];
const EXPIRY_MS: u64 = 250;
const OPEN_EVENT: u64 = 7;

#[derive(Default)]
pub(crate) struct Navigation {
    owner: Mutex<Weak<Lease>>,
    epoch: AtomicU64,
}

pub(super) struct Lease {
    suffix: String,
    image: Option<[u8; 32]>,
    revoked: Arc<AtomicBool>,
    worker: Current,
    generation: u64,
    start: Instant,
    heartbeat: AtomicU64,
    pending: AtomicU64,
    capture: bool,
    buttons: Option<Buttons>,
}

// One sampling thread, one hook. Keep short taps between snapshots. A
// contended writer skips a sample and retries with the latest state next tick.
struct Buttons {
    valid: AtomicBool,
    history: Mutex<History>,
}

struct History {
    changes: VecDeque<(u64, u32)>,
    latest: Option<(u64, u32)>,
}

impl Buttons {
    fn observe(&self, now: u64, mask: Option<u32>) {
        let Some(mask) = mask else {
            self.valid.store(false, Ordering::Release);
            return;
        };
        let Ok(mut history) = self.history.try_lock() else {
            return;
        };
        if !self.valid.load(Ordering::Acquire) {
            history.changes.clear();
            history.latest = None;
        }
        if history.latest.is_none_or(|(_, last)| last != mask) {
            if history.changes.len() == WINDOW {
                history.changes.pop_front();
            }
            history.changes.push_back((now, mask));
        }
        history.latest = Some((now, mask));
        self.valid.store(true, Ordering::Release);
    }
}

impl Navigation {
    pub(super) fn grant(
        &self,
        hook: &str,
        image: Option<[u8; 32]>,
        revoked: Arc<AtomicBool>,
        worker: Current,
        grants: &BTreeSet<Grant>,
    ) -> Option<Arc<Lease>> {
        let suffix = hook.strip_prefix("core.session-hooks")?;
        let mut owner = self.owner.lock().ok()?;
        if owner.upgrade().is_some_and(|old| old.current()) {
            return None;
        }
        let lease = Arc::new(Lease {
            suffix: suffix.into(),
            image,
            revoked,
            worker,
            generation: fields::generation(),
            start: Instant::now(),
            heartbeat: AtomicU64::new(0),
            pending: AtomicU64::new(0),
            capture: grants.contains(&Grant::NavigationCapture),
            buttons: grants.contains(&Grant::NavigationButtons).then(|| Buttons {
                valid: AtomicBool::new(false),
                history: Mutex::new(History {
                    changes: VecDeque::with_capacity(WINDOW),
                    latest: None,
                }),
            }),
        });
        *owner = Arc::downgrade(&lease);
        self.epoch.fetch_add(1, Ordering::Release);
        Some(lease)
    }
}

impl Lease {
    fn current(&self) -> bool {
        !self.revoked.load(Ordering::Acquire)
            && self.generation == fields::generation()
            && (self.worker)()
    }

    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    // Eight ordered nibbles. One producer, one consumer. A slow consumer
    // never causes an extra call or a wait in the input path.
    fn push(&self, event: u64) {
        let _ = self
            .pending
            .try_update(Ordering::Release, Ordering::Relaxed, |bits| {
                (bits >> 28 == 0).then_some((bits << 4) | event)
            });
    }

    pub(super) fn take_buttons(&self) -> Option<Vec<(u64, u32)>> {
        let buttons = self.buttons.as_ref()?;
        let mut history = buttons.history.lock().ok()?;
        if !buttons.valid.load(Ordering::Acquire) || !self.current() {
            return None;
        }
        let now = self.now();
        let mut result: Vec<_> = history
            .changes
            .drain(..)
            .filter(|(ms, _)| now.saturating_sub(*ms) <= EXPIRY_MS)
            .collect();
        // Preserve the edge time on a transition. Return a fresh level on
        // subsequent polls so clients can also measure an ongoing hold.
        if result.is_empty()
            && let Some(sample) = history
                .latest
                .filter(|(ms, _)| now.saturating_sub(*ms) <= EXPIRY_MS)
        {
            result.push(sample);
        }
        Some(result)
    }

    pub(super) fn read(&self) -> Option<Vec<&'static str>> {
        let now = self.now();
        let previous = self.heartbeat.swap(now, Ordering::AcqRel);
        let mut bits = self.pending.swap(0, Ordering::AcqRel);
        if !self.current() {
            return None;
        }
        if now.saturating_sub(previous) > EXPIRY_MS {
            bits = 0;
            if let Some(buttons) = &self.buttons {
                buttons.observe(now, None);
            }
        }
        let mut events = Vec::new();
        while bits != 0 {
            let code = bits & 15;
            events.push(if code == OPEN_EVENT {
                "open"
            } else {
                BUTTONS[(code - 1) as usize].1
            });
            bits >>= 4;
        }
        events.reverse();
        Some(events)
    }
}

/// Owned by the trusted sampling thread, before desktop contributions.
#[derive(Default)]
pub(crate) struct Cursor {
    seen: u64,
    owner: Weak<Lease>,
    previous: Option<u32>,
    requesting: bool,
    captured: u32,
    panel: bool,
    pub(crate) capture_pad: bool,
}

impl Cursor {
    #[cfg(test)]
    pub(crate) fn route(
        &mut self,
        nav: &Navigation,
        focused: bool,
        panel: Option<&Panel>,
        buttons: Option<u32>,
    ) -> u32 {
        self.route_request(nav, focused, panel, buttons, None)
    }

    pub(crate) fn route_request(
        &mut self,
        nav: &Navigation,
        focused: bool,
        panel: Option<&Panel>,
        buttons: Option<u32>,
        request: Option<[u8; 32]>,
    ) -> u32 {
        let edge = request.is_some() && !self.requesting;
        self.requesting = request.is_some();
        self.capture_pad = false;
        let current = buttons.unwrap_or(0);
        self.captured &= current;
        let epoch = nav.epoch.load(Ordering::Acquire);
        if epoch != self.seen {
            self.previous = None;
            self.panel = false;
            let Ok(owner) = nav.owner.try_lock() else {
                return self.captured;
            };
            self.owner = owner.clone();
            self.seen = epoch;
        }
        if epoch == 0 {
            return self.captured;
        }
        let Some(lease) = self.owner.upgrade() else {
            return self.captured;
        };
        if !focused
            || buttons.is_none()
            || !lease.current()
            || lease
                .now()
                .saturating_sub(lease.heartbeat.load(Ordering::Acquire))
                > EXPIRY_MS
        {
            self.previous = None;
            self.panel = false;
            lease.pending.store(0, Ordering::Release);
            if let Some(buttons) = &lease.buttons {
                buttons.observe(lease.now(), None);
            }
            return self.captured;
        }
        let own =
            panel.is_some_and(|p| p.focus && p.name == lease.suffix && p.image == lease.image);
        if self.panel && !own {
            // A menu was dismissed or covered before queued input arrived.
            lease.pending.store(0, Ordering::Release);
        }
        let was_open = self.panel;
        self.panel = own;
        if let Some(buttons) = &lease.buttons {
            buttons.observe(lease.now(), (own || panel.is_none()).then_some(current));
        }
        self.capture_pad = own && lease.capture;
        if self.capture_pad {
            self.captured |= current;
        }
        let Some(previous) = self.previous.replace(current) else {
            return self.captured;
        };
        if own {
            for (index, &(mask, _)) in BUTTONS.iter().enumerate() {
                if current & mask == 0 {
                    continue;
                }
                self.captured |= mask;
                if was_open && previous & mask == 0 {
                    lease.push(index as u64 + 1);
                }
            }
        } else if panel.is_none()
            && current == OPEN
            && previous & OPEN != OPEN
            && self.captured & OPEN == 0
        {
            self.captured |= OPEN;
            lease.push(OPEN_EVENT);
        } else if panel.is_none() && edge && request == lease.image {
            lease.push(OPEN_EVENT);
        }
        self.captured
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_requests_require_a_fresh_focused_same_image_owner() {
        let nav = Navigation::default();
        let mut cursor = Cursor::default();
        let revoked = Arc::new(AtomicBool::new(false));
        let lease = nav
            .grant(
                "core.session-hooks.menu",
                Some([7; 32]),
                revoked.clone(),
                Arc::new(|| true),
                &BTreeSet::from([Grant::Navigation]),
            )
            .unwrap();
        let mut request = |focused, image| {
            assert_eq!(cursor.route_request(&nav, focused, None, Some(0), image), 0);
        };
        request(true, None);
        request(true, Some([8; 32]));
        request(true, None);
        request(false, Some([7; 32]));
        request(true, Some([7; 32]));
        assert!(lease.read().unwrap().is_empty());
        request(true, None);
        request(true, Some([7; 32]));
        request(true, Some([7; 32]));
        assert_eq!(lease.read().unwrap(), ["open"]);
        revoked.store(true, Ordering::Release);
        request(true, None);
        request(true, Some([7; 32]));
        assert_eq!(lease.pending.load(Ordering::Acquire), 0);
    }

    #[test]
    fn a_slow_consumer_loses_expired_actions_and_capture() {
        let nav = Navigation::default();
        let lease = Arc::new(Lease {
            suffix: ".menu".into(),
            image: None,
            revoked: Default::default(),
            worker: Arc::new(|| true),
            generation: fields::generation(),
            start: Instant::now() - Duration::from_millis(EXPIRY_MS + 1),
            heartbeat: AtomicU64::new(0),
            pending: AtomicU64::new(OPEN_EVENT),
            capture: false,
            buttons: None,
        });
        *nav.owner.lock().unwrap() = Arc::downgrade(&lease);
        nav.epoch.store(1, Ordering::Release);
        let mut cursor = Cursor::default();
        cursor.route(&nav, true, None, Some(0));
        assert_eq!(cursor.route(&nav, true, None, Some(OPEN)), 0);
        lease.push(OPEN_EVENT);
        assert!(lease.read().unwrap().is_empty());
        cursor.route(&nav, true, None, Some(0));
        assert_eq!(cursor.route(&nav, true, None, Some(OPEN)), OPEN);
        assert_eq!(lease.read().unwrap(), ["open"]);
    }

    #[test]
    fn owner_focus_and_release_bound_delivery() {
        let nav = Navigation::default();
        let mut cursor = Cursor::default();
        let panel = Panel {
            name: ".menu".into(),
            image: Some([7; 32]),
            focus: true,
            ..Default::default()
        };
        let revoked = Arc::new(AtomicBool::new(false));
        assert_eq!(cursor.route(&nav, true, None, Some(OPEN)), 0);
        let lease = nav
            .grant(
                "core.session-hooks.menu",
                panel.image,
                revoked.clone(),
                Arc::new(|| true),
                &BTreeSet::new(),
            )
            .unwrap();
        assert!(
            nav.grant(
                "core.session-hooks.other",
                None,
                Default::default(),
                Arc::new(|| true),
                &BTreeSet::new(),
            )
            .is_none()
        );
        // A held chord at approval or focus gain does not open anything.
        assert_eq!(cursor.route(&nav, true, None, Some(OPEN)), 0);
        assert!(lease.read().unwrap().is_empty());
        cursor.route(&nav, true, None, Some(0));
        assert_eq!(cursor.route(&nav, true, None, Some(OPEN)), OPEN);
        assert_eq!(cursor.route(&nav, true, None, Some(0x10)), 0x10);
        assert_eq!(lease.read().unwrap(), ["open"]);
        assert_eq!(cursor.route(&nav, true, None, Some(1)), 0);
        let mut other = panel.clone();
        other.image = Some([8; 32]);
        for p in [
            &other,
            &Panel {
                name: ".other".into(),
                ..panel.clone()
            },
        ] {
            cursor.route(&nav, true, Some(p), Some(0));
            assert_eq!(cursor.route(&nav, true, Some(p), Some(0x1000)), 0);
        }
        assert!(lease.read().unwrap().is_empty());
        cursor.route(&nav, true, Some(&panel), Some(0));
        assert_eq!(cursor.route(&nav, true, Some(&panel), Some(0x4202)), 2);
        assert_eq!(cursor.route(&nav, true, Some(&panel), Some(0x1000)), 0x1000);
        cursor.route(&nav, true, Some(&panel), Some(0x1000));
        assert_eq!(lease.read().unwrap(), ["down", "select"]);
        assert_eq!(cursor.route(&nav, true, None, Some(0x1000)), 0x1000);
        assert_eq!(cursor.route(&nav, true, None, Some(0x4320)), 0); // graph chord
        assert_eq!(cursor.route(&nav, true, None, Some(0x0330)), 0); // disconnect
        cursor.route(&nav, true, Some(&panel), Some(0));
        cursor.route(&nav, true, Some(&panel), Some(1));
        cursor.route(&nav, false, Some(&panel), Some(1));
        assert!(lease.read().unwrap().is_empty());
        cursor.route(&nav, true, Some(&panel), Some(0));
        for _ in 0..15 {
            cursor.route(&nav, true, Some(&panel), Some(4));
            cursor.route(&nav, true, Some(&panel), Some(0));
        }
        assert_eq!(lease.read().unwrap(), ["left"; 8]);
        revoked.store(true, Ordering::Release);
        assert_eq!(cursor.route(&nav, true, Some(&panel), Some(2)), 0);
        assert!(lease.read().is_none());
        let next = nav
            .grant(
                "core.session-hooks.menu",
                panel.image,
                Default::default(),
                Arc::new(|| true),
                &BTreeSet::new(),
            )
            .unwrap();
        cursor.route(&nav, true, Some(&panel), Some(0x1000));
        assert!(next.read().unwrap().is_empty());
    }
}
