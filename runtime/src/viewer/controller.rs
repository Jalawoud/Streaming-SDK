//! Focused per-player activity and scalar limits for independent viewer hooks.
//! A hook owns its lease. The SDL owner retains only weak references. No IPC,
//! allocation or wait for a subscriber occurs when processing a sample.
use super::{Current, fields};
use std::{
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering},
    },
    time::Instant,
};

const MAX_HOOKS: usize = 16;
const FRESH_MS: u64 = 250;
#[cfg(all(test, any(windows, target_os = "linux")))]
mod tests;
pub(super) const SUPPORTED: bool = cfg!(all(
    any(sdl_controllers, test),
    any(target_os = "linux", windows)
));

impl super::Scope {
    pub(super) fn controller_lease(&mut self) -> Option<&Lease> {
        if self.controller.is_none() {
            self.controller = self.viewer.controllers.grant(
                self.launcher.as_ref()?.revoked.clone(),
                self.current.clone(),
            );
        }
        self.controller.as_deref().filter(|lease| lease.active())
    }
}

pub(crate) struct Bus {
    id: u64,
    epoch: AtomicU64,
    leases: Mutex<[Weak<Lease>; MAX_HOOKS]>,
}

impl Default for Bus {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            epoch: AtomicU64::new(0),
            leases: Mutex::default(),
        }
    }
}

pub(super) struct Lease {
    generation: u64,
    current: Current,
    revoked: Arc<AtomicBool>,
    start: Instant,
    players: [Player; 16],
}

struct Player {
    observing: AtomicBool,
    latest: AtomicU64,
    // Two independently authorized percentages. Only the hook thread
    // writes them, after confirmation of the exact proposed values.
    limits: AtomicU16,
}

impl Default for Player {
    fn default() -> Self {
        Self {
            observing: AtomicBool::new(false),
            latest: AtomicU64::new(0),
            limits: AtomicU16::new(u16::from_le_bytes([0, 100])),
        }
    }
}

#[derive(serde::Serialize, Debug, Eq, PartialEq)]
pub(super) struct Activity {
    left: u8,
    right: u8,
}

impl Bus {
    pub(super) fn grant(&self, revoked: Arc<AtomicBool>, current: Current) -> Option<Arc<Lease>> {
        let mut slots = self.leases.lock().ok()?;
        let slot = slots
            .iter_mut()
            .find(|slot| slot.upgrade().is_none_or(|lease| !lease.active()))?;
        let lease = Arc::new(Lease {
            generation: fields::generation(),
            current,
            revoked,
            start: Instant::now(),
            players: Default::default(),
        });
        if !lease.active() {
            return None;
        }
        *slot = Arc::downgrade(&lease);
        self.epoch.fetch_add(1, Ordering::Release);
        Some(lease)
    }
}

impl Lease {
    fn active(&self) -> bool {
        !self.revoked.load(Ordering::Acquire)
            && self.generation == fields::generation()
            && (self.current)()
    }

    pub(super) fn watch(&self) {
        self.players[0].observing.store(true, Ordering::Release);
    }

    pub(super) fn set(&self, deadzone: Option<u8>, rumble: Option<u8>) -> bool {
        self.set_at(0, false, deadzone, rumble)
    }

    pub(super) fn set_at(
        &self,
        slot: usize,
        observe: bool,
        deadzone: Option<u8>,
        rumble: Option<u8>,
    ) -> bool {
        let Some(player) = self.players.get(slot) else {
            return false;
        };
        if !self.active()
            || (!observe && deadzone.is_none() && rumble.is_none())
            || deadzone.is_some_and(|n| n > 25)
            || rumble.is_some_and(|n| n > 100)
        {
            return false;
        }
        let [d, r] = player.limits.load(Ordering::Relaxed).to_le_bytes();
        player.limits.store(
            u16::from_le_bytes([deadzone.unwrap_or(d), rumble.unwrap_or(r)]),
            Ordering::Release,
        );
        if observe {
            player.observing.store(true, Ordering::Release);
        }
        true
    }

    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64 + 1
    }

    pub(super) fn read(&self) -> Option<Activity> {
        self.read_at(0).flatten()
    }

    // Outer None denies an unauthorized request. Inner None means there
    // was no fresh sample for this player, regardless of device presence.
    pub(super) fn read_at(&self, slot: usize) -> Option<Option<Activity>> {
        let player = self.players.get(slot)?;
        if !player.observing.load(Ordering::Acquire) || !self.active() {
            return None;
        }
        let latest = player.latest.swap(0, Ordering::AcqRel);
        if latest == 0 || self.now().saturating_sub(latest >> 16) > FRESH_MS || !self.active() {
            return self.active().then_some(None);
        }
        Some(Some(Activity {
            left: latest as u8,
            right: (latest >> 8) as u8,
        }))
    }
}

#[derive(Default)]
pub(crate) struct Cursor {
    id: u64,
    epoch: u64,
    leases: [Weak<Lease>; MAX_HOOKS],
}

fn square(x: i16, y: i16) -> u32 {
    // Both components can be i16::MIN. Their squared sum fits u32, not i32.
    u32::from(x.unsigned_abs()).pow(2) + u32::from(y.unsigned_abs()).pow(2)
}

impl Cursor {
    pub(crate) fn refresh(&mut self, bus: &Bus) {
        // Keep the last approved limits during registration on this same
        // viewer. On a different viewer abandon the old leases before
        // attempting a nonblocking refresh, even if the new bus is busy.
        if bus.id != self.id {
            self.id = bus.id;
            self.epoch = 0;
        }
        let epoch = bus.epoch.load(Ordering::Acquire);
        if self.epoch != epoch
            && let Ok(leases) = bus.leases.try_lock()
        {
            self.leases.clone_from(&*leases);
            self.epoch = epoch;
        }
    }

    fn live(&self) -> impl Iterator<Item = Arc<Lease>> + '_ {
        let count = if self.epoch == 0 { 0 } else { MAX_HOOKS };
        self.leases[..count]
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|lease| lease.active())
    }

    /// Called with the trusted SDL axes before any optional mapper. No
    /// direction, triggers, button masks, sensor data or device handles.
    pub(crate) fn observe(&self, axes: Option<[i16; 4]>) {
        self.observe_players(|slot| if slot == 0 { axes } else { None });
    }

    pub(crate) fn observe_players(&self, axes: impl Fn(usize) -> Option<[i16; 4]>) {
        let magnitude = |x, y| {
            let raw = square(x, y).isqrt().min(32767);
            u64::from((raw * 20 + 16383) / 32767 * 5)
        };
        for lease in self.live() {
            for (slot, player) in lease.players.iter().enumerate() {
                if !player.observing.load(Ordering::Acquire) {
                    continue;
                }
                let value = axes(slot).map_or(0, |[lx, ly, rx, ry]| {
                    lease.now() << 16 | magnitude(rx, ry) << 8 | magnitude(lx, ly)
                });
                player.latest.store(value, Ordering::Release);
            }
        }
    }

    /// Erase only small deflections. Compose all restrictions without
    /// allowing a later contributor to reintroduce suppressed motion.
    pub(crate) fn sticks(&self, lx: &mut i16, ly: &mut i16, rx: &mut i16, ry: &mut i16) {
        self.sticks_at(0, lx, ly, rx, ry)
    }

    pub(crate) fn sticks_at(
        &self,
        slot: usize,
        lx: &mut i16,
        ly: &mut i16,
        rx: &mut i16,
        ry: &mut i16,
    ) {
        let Some(percent) = self
            .live()
            .map(|lease| lease.players[slot].limits.load(Ordering::Acquire) as u8)
            .max()
        else {
            return;
        };
        let radius = 32767 * u32::from(percent) / 100;
        for (x, y) in [(lx, ly), (rx, ry)] {
            if square(*x, *y) <= radius * radius {
                *x = 0;
                *y = 0;
            }
        }
    }

    pub(crate) fn rumble(&self) -> u8 {
        self.rumble_at(0)
    }

    fn rumble_at(&self, slot: usize) -> u8 {
        self.live()
            .map(|lease| (lease.players[slot].limits.load(Ordering::Acquire) >> 8) as u8)
            .min()
            .unwrap_or(100)
    }

    pub(crate) fn motors(&self, values: [u16; 2]) -> [u16; 2] {
        self.motors_at(0, values)
    }

    pub(crate) fn motors_at(&self, slot: usize, values: [u16; 2]) -> [u16; 2] {
        let percent = u32::from(self.rumble_at(slot));
        values.map(|value| (u32::from(value) * percent / 100) as u16)
    }
}
