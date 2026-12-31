//! Session-local navigation. Button observation and whole-pad capture
//! are separately approved extensions of the original semantic route.
use super::*;
use crate::desktop::Panel;
use std::sync::{Weak, atomic::AtomicBool};

#[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
pub(crate) mod keyboard;

use streaming_client_input::policy::MENU_OPEN as OPEN;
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
const SELECT_EVENT: u64 = 5;
const BACK_EVENT: u64 = 6;

// Match the approved controller-hook bound. Admission fails visibly at
// capacity. Input sampling never allocates and never waits for a registrant.
const MAX_HOOKS: usize = 16;

pub(crate) struct Navigation {
    id: u64,
    leases: Mutex<[Weak<Lease>; MAX_HOOKS]>,
    epoch: AtomicU64,
}

impl Default for Navigation {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            leases: Mutex::default(),
            epoch: AtomicU64::new(0),
        }
    }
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
    synchronous: bool,
    capture: bool,
    menu_focus: MenuFocus,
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
        menu_focus: MenuFocus,
    ) -> Option<Arc<Lease>> {
        self.register(
            hook.strip_prefix("core.session-hooks")?,
            image,
            revoked,
            worker,
            Some(grants),
            menu_focus,
        )
    }
    fn register(
        &self,
        suffix: &str,
        image: Option<[u8; 32]>,
        revoked: Arc<AtomicBool>,
        worker: Current,
        grants: Option<&BTreeSet<Grant>>,
        menu_focus: MenuFocus,
    ) -> Option<Arc<Lease>> {
        let mut slots = self.leases.lock().ok()?;
        // Never register the same panel identity twice. Distinct workers
        // opening different panels need independent input histories.
        if slots
            .iter()
            .filter_map(Weak::upgrade)
            .any(|old| old.suffix == suffix && old.image == image && old.current())
        {
            return None;
        }
        let slot = slots
            .iter_mut()
            .find(|old| old.upgrade().is_none_or(|lease| !lease.current()))?;
        let lease = Arc::new(Lease {
            suffix: suffix.into(),
            image,
            revoked,
            worker,
            generation: fields::generation(),
            start: Instant::now(),
            heartbeat: AtomicU64::new(0),
            pending: AtomicU64::new(0),
            synchronous: grants.is_none(),
            capture: grants.is_some_and(|g| g.contains(&Grant::NavigationCapture)),
            menu_focus,
            buttons: grants
                .is_some_and(|g| g.contains(&Grant::NavigationButtons))
                .then(|| Buttons {
                    valid: AtomicBool::new(false),
                    history: Mutex::new(History {
                        changes: VecDeque::with_capacity(WINDOW),
                        latest: None,
                    }),
                }),
        });
        if !lease.current() {
            return None;
        }
        *slot = Arc::downgrade(&lease);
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
    id: u64,
    seen: u64,
    routes: [Route; MAX_HOOKS],
    swap_faces: bool,
    #[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
    attachments: [u32; 16],
    requesting: bool,
    // A button stays consumed on its own slot until release, including
    // when the overlay closes or a different overlay takes focus.
    captured: [u32; 16],
    pub(crate) capture_pad: bool,
    pub(crate) capture_all: bool,
}

#[derive(Default)]
struct Route {
    owner: Weak<Lease>,
    pads: [Reader; 16],
    panel: bool,
}

// The viewer receives the local direction, never the axis value or identity.
// Each reader arms only after sampling this pad under the current approval.
#[derive(Clone, Copy, Default)]
struct Reader {
    previous: Option<u32>,
    repeat: Option<u64>,
}

impl Reader {
    fn actions(&mut self, buttons: u32, now: u64, active: bool) -> u32 {
        let Some(previous) = self.previous.replace(buttons) else {
            return 0;
        };
        if !active {
            self.repeat = None;
            return 0;
        }
        let mut edge = buttons & !previous;
        let direction = buttons & 3;
        if !matches!(direction, 1 | 2) {
            self.repeat = None;
        } else if direction != previous & 3 {
            self.repeat = Some(now + 400);
        } else if self.repeat.is_some_and(|at| now >= at) {
            edge |= direction;
            self.repeat = Some(now + 120);
        }
        edge
    }
}

pub(crate) type Pads = [Option<(u32, i16)>; 16];

impl Cursor {
    // A hotplug can reuse an occupied slot between successive polls.
    // Invalidate only that slot, including a partially held shortcut.
    #[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
    pub(crate) fn attachments(
        &mut self,
        current: [u32; 16],
        mut keyboard: Option<&mut keyboard::Keyboard>,
    ) {
        if self.attachments == current {
            return;
        }
        for (slot, &token) in current.iter().enumerate() {
            if token == self.attachments[slot] {
                continue;
            }
            self.captured[slot] = 0;
            if let Some(keys) = keyboard.as_deref_mut() {
                keys.detach(slot);
            }
            if slot == 0 {
                self.requesting = false;
            }
            for route in &mut self.routes {
                route.pads[slot] = Reader::default();
                if slot == 0
                    && let Some(lease) = route.owner.upgrade()
                    && let Some(buttons) = &lease.buttons
                {
                    buttons.observe(0, None);
                }
            }
        }
        self.attachments = current;
    }

    #[cfg(any(sdl_controllers, test))]
    pub(crate) fn for_input(swap_faces: bool) -> Self {
        Self {
            swap_faces,
            ..Default::default()
        }
    }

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

    #[cfg(test)]
    pub(crate) fn route_request(
        &mut self,
        nav: &Navigation,
        focused: bool,
        panel: Option<&Panel>,
        buttons: Option<u32>,
        request: Option<[u8; 32]>,
    ) -> u32 {
        let mut pads = [None; 16];
        pads[0] = buttons.map(|b| (b, 0));
        self.route_pads(nav, focused, panel, &pads, request)[0]
    }

    pub(crate) fn route_pads(
        &mut self,
        nav: &Navigation,
        focused: bool,
        panel: Option<&Panel>,
        pads: &Pads,
        request: Option<[u8; 32]>,
    ) -> [u32; 16] {
        let edge = request.is_some() && !self.requesting;
        self.requesting = request.is_some();
        self.capture_pad = false;
        self.capture_all = false;
        for (held, pad) in self.captured.iter_mut().zip(pads) {
            *held &= pad.map_or(0, |(buttons, _)| buttons);
        }
        if self.id != nav.id {
            self.id = nav.id;
            self.seen = 0;
        }
        let epoch = nav.epoch.load(Ordering::Acquire);
        if epoch != self.seen
            && let Ok(slots) = nav.leases.try_lock()
        {
            for (route, lease) in self.routes.iter_mut().zip(slots.iter()) {
                // Retain a sibling's held button state across unrelated
                // approvals. A new reader must sample a fresh edge.
                if self.seen == 0 || !route.owner.ptr_eq(lease) {
                    *route = Route {
                        owner: lease.clone(),
                        ..Default::default()
                    };
                }
            }
            self.seen = epoch;
        }
        if self.seen == 0 {
            return self.captured;
        }
        let chord_available = self.captured.map(|held| held & OPEN == 0);
        for route in &mut self.routes {
            let Some(lease) = route.owner.upgrade() else {
                continue;
            };
            let all = lease.menu_focus == MenuFocus::All;
            let count = if all { pads.len() } else { 1 };
            let now = lease.now();
            let active = focused && pads[..count].iter().any(Option::is_some) && lease.current();
            if !active || now.saturating_sub(lease.heartbeat.load(Ordering::Acquire)) > EXPIRY_MS {
                route.pads = Default::default();
                route.panel = false;
                lease.pending.store(0, Ordering::Release);
                if let Some(buttons) = &lease.buttons {
                    buttons.observe(lease.now(), None);
                }
                // Hook polling has independent liveness. The keyboard route
                // runs on this same thread and just rechecked focus and all
                // owners. Rearm from this sample, with no old edges or actions.
                if !active || !lease.synchronous {
                    continue;
                }
            }
            let own =
                panel.is_some_and(|p| p.focus && p.name == lease.suffix && p.image == lease.image);
            if route.panel && !own {
                // A menu was dismissed or covered before queued input arrived.
                lease.pending.store(0, Ordering::Release);
            }
            let was_open = route.panel;
            route.panel = own;
            if let Some(buttons) = &lease.buttons {
                // Raw button readers retain their separately approved, primary-only view.
                buttons.observe(now, pads[0].filter(|_| own || panel.is_none()).map(|p| p.0));
            }
            let protected = lease.menu_focus != MenuFocus::Actions;
            let capture = own && (lease.capture || protected);
            self.capture_pad |= capture;
            self.capture_all |= capture && all;
            let mut toggle = false;
            for (slot, reader) in route.pads[..count].iter_mut().enumerate() {
                let Some((current, vertical)) = pads[slot] else {
                    *reader = Reader::default();
                    continue;
                };
                let mut buttons = current;
                if all && current & 3 == 0 {
                    if vertical > 16384 {
                        buttons |= 1;
                    }
                    if vertical < -16384 {
                        buttons |= 2;
                    }
                }
                let previous = reader.previous;
                let pressed = reader.actions(buttons, now, own && was_open);
                let Some(previous) = previous else { continue };
                let opener = current == OPEN && previous & OPEN != OPEN;
                let asked = slot == 0 && edge && request == lease.image;
                if own {
                    // Never repeat an activation. Only direction keys may repeat
                    // on the shared route. No pad index is attached to an event.
                    toggle |= protected && was_open && (opener || asked);
                    for (index, &(mask, _)) in BUTTONS.iter().enumerate() {
                        self.captured[slot] |= current & mask;
                        if pressed & mask != 0 && (all || previous & mask == 0) {
                            // Only the semantic action changes. Capture, the
                            // opener and separately approved masks stay physical.
                            let action = match (self.swap_faces, mask) {
                                (true, 0x1000) => BACK_EVENT,
                                (true, 0x2000) => SELECT_EVENT,
                                _ => index as u64 + 1,
                            };
                            lease.push(action);
                        }
                    }
                } else if panel.is_none() {
                    if opener && chord_available[slot] {
                        self.captured[slot] |= OPEN;
                        toggle = true;
                    }
                    toggle |= asked;
                }
            }
            if capture {
                for (held, pad) in self.captured.iter_mut().zip(&pads[..count]) {
                    *held |= pad.map_or(0, |p| p.0);
                }
            }
            if toggle {
                lease.push(if own { BACK_EVENT } else { OPEN_EVENT });
            }
        }
        self.captured
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swapped_actions_follow_the_user_on_every_pad_but_capture_physical_buttons() {
        for swap in [true, false] {
            let nav = Navigation::default();
            let panel = Panel {
                name: ".menu".into(),
                image: Some([7; 32]),
                focus: true,
                ..Default::default()
            };
            let lease = nav
                .grant(
                    "core.session-hooks.menu",
                    panel.image,
                    Default::default(),
                    Arc::new(|| true),
                    &BTreeSet::from([Grant::Navigation, Grant::NavigationButtons]),
                    MenuFocus::All,
                )
                .unwrap();
            let mut cursor = Cursor::for_input(swap);
            let mut pads = [None; 16];
            pads[0] = Some((0, 0));
            pads[15] = Some((0, 0));
            cursor.route_pads(&nav, true, None, &pads, None);
            pads[15] = Some((OPEN, 0));
            assert_eq!(cursor.route_pads(&nav, true, None, &pads, None)[15], OPEN);
            assert_eq!(lease.read().unwrap(), ["open"]);
            pads[15] = Some((0, 0));
            cursor.route_pads(&nav, true, Some(&panel), &pads, None);
            lease.take_buttons().unwrap();
            pads[0] = Some((0x1001, 0));
            pads[15] = Some((0x2000, 0));
            let held = cursor.route_pads(&nav, true, Some(&panel), &pads, None);
            assert_eq!((held[0], held[15]), (0x1001, 0x2000));
            assert_eq!(
                lease.read().unwrap(),
                if swap {
                    ["up", "back", "select"]
                } else {
                    ["up", "select", "back"]
                }
            );
            assert_eq!(lease.take_buttons().unwrap()[0].1, 0x1001);
            assert_eq!(cursor.route_pads(&nav, true, None, &pads, None), held);
            assert!(lease.read().unwrap().is_empty());
        }
    }

    #[test]
    fn repeat_only_directions_while_the_same_panel_owns_focus() {
        let mut reader = Reader::default();
        assert_eq!(reader.actions(0, 0, false), 0);
        assert_eq!(reader.actions(0x1002, 1, true), 0x1002);
        assert_eq!(reader.actions(0x1002, 400, true), 0);
        assert_eq!(reader.actions(0x1002, 401, true), 2);
        assert_eq!(reader.actions(0x1002, 520, true), 0);
        assert_eq!(reader.actions(0x1002, 521, true), 2);
        assert_eq!(reader.actions(0x1001, 545, true), 1);
        assert_eq!(reader.actions(0x1001, 1000, false), 0);
        assert_eq!(reader.actions(0x1001, 1010, true), 0);
    }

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
                MenuFocus::Actions,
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
    fn address_and_session_identity_bound_concurrent_routes() {
        let subscribe = |nav: &Navigation, name: &str, byte: u8| {
            nav.grant(
                name,
                Some([byte; 32]),
                Default::default(),
                Arc::new(|| true),
                &BTreeSet::from([Grant::Navigation]),
                MenuFocus::Actions,
            )
            .unwrap()
        };
        let a = Navigation::default();
        let b = Navigation::default();
        let first = subscribe(&a, "core.session-hooks.first", 1);
        let second = subscribe(&a, "core.session-hooks.second", 2);
        let third = subscribe(&b, "core.session-hooks.third", 3);
        let mut cursor = Cursor::default();
        cursor.route_request(&a, true, None, Some(0), None);
        cursor.route_request(&a, true, None, Some(0), Some([2; 32]));
        assert!(first.read().unwrap().is_empty());
        assert_eq!(second.read().unwrap(), ["open"]);
        // Never route to an old viewer while a new one is registering.
        let lock = b.leases.lock().unwrap();
        cursor.route_request(&b, true, None, Some(0), None);
        assert_eq!(cursor.route(&b, true, None, Some(OPEN)), 0);
        assert!(first.read().unwrap().is_empty());
        assert!(second.read().unwrap().is_empty());
        drop(lock);
        assert_eq!(cursor.route(&b, true, None, Some(OPEN)), 0);
        assert!(third.read().unwrap().is_empty());
        cursor.route(&b, true, None, Some(0));
        assert_eq!(cursor.route(&b, true, None, Some(OPEN)), OPEN);
        assert_eq!(third.read().unwrap(), ["open"]);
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
            synchronous: false,
            capture: false,
            menu_focus: MenuFocus::Actions,
            buttons: None,
        });
        nav.leases.lock().unwrap()[0] = Arc::downgrade(&lease);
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
                MenuFocus::Actions,
            )
            .unwrap();
        assert!(
            nav.grant(
                "core.session-hooks.menu",
                panel.image,
                Default::default(),
                Arc::new(|| true),
                &BTreeSet::new(),
                MenuFocus::Actions,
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
                MenuFocus::Actions,
            )
            .unwrap();
        cursor.route(&nav, true, Some(&panel), Some(0x1000));
        assert!(next.read().unwrap().is_empty());
    }
}
