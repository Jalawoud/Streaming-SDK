//! Session-local, one-way navigation. A grant can observe a dedicated opener
//! and semantic actions in its own focused panel. It never sees a pad ID,
//! transport button mask, axes or the controls of a second player.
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
}

impl Navigation {
    pub(super) fn grant(
        &self,
        hook: &str,
        image: Option<[u8; 32]>,
        revoked: Arc<AtomicBool>,
        worker: Current,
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

    pub(super) fn read(&self) -> Option<Vec<&'static str>> {
        let now = self.now();
        let previous = self.heartbeat.swap(now, Ordering::AcqRel);
        let mut bits = self.pending.swap(0, Ordering::AcqRel);
        if !self.current() {
            return None;
        }
        if now.saturating_sub(previous) > EXPIRY_MS {
            bits = 0;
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
    captured: u32,
    panel: bool,
}

impl Cursor {
    pub(crate) fn route(
        &mut self,
        nav: &Navigation,
        focused: bool,
        panel: Option<&Panel>,
        buttons: Option<u32>,
    ) -> u32 {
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
        }
        self.captured
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            )
            .unwrap();
        assert!(
            nav.grant(
                "core.session-hooks.other",
                None,
                Default::default(),
                Arc::new(|| true)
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
            )
            .unwrap();
        cursor.route(&nav, true, Some(&panel), Some(0x1000));
        assert!(next.read().unwrap().is_empty());
    }
}
