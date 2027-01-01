//! Opt-in mitigation for Bluetooth DualSense reports that jump from the
//! right edge into the left half of travel. SDL remains the input source.
//! Only veto a leftward value if the same X/Y pair was seen inside a burst
//! on this handle's physical device. Never manufacture a held direction.
use super::sys;
use std::{
    collections::VecDeque,
    ffi::CStr,
    fs::File,
    io::{ErrorKind, Read},
    os::unix::fs::OpenOptionsExt,
    ptr::NonNull,
};

// DualSense sensor timestamps wrap at 32 bits and tick three times per us.
// Use device time: a delayed viewer can drain many reports in one iteration.
const MS: u32 = 3000;
const HISTORY: usize = 24;
const EDGE: u8 = 212;
const COUNTS_PER_MS: u32 = 34;
const ARM_WINDOW: u32 = 12 * MS;
// Isolated drops in the right-edge sweep lasted up to ~33 ms. The
// oscillating case stayed across center for ~380 ms. Neither timer can
// be extended by a held sample, including repeated full-scale values.
const SINGLE_LIMIT: u32 = 40 * MS;
const BURST_LIMIT: u32 = 450 * MS;

#[derive(Clone, Copy)]
struct Point {
    time: u32,
    x: u8,
    y: u8,
}

struct Burst {
    start: u32,
    unsettled: u32,
    bounced: bool,
}

#[derive(Default)]
struct Detector {
    last_right: Option<u32>,
    burst: Option<Burst>,
    history: VecDeque<(Point, bool)>,
}

impl Detector {
    // A turn can start before the oscillation has settled. A continuous
    // descent through center is evidence for that turn, even in a burst.
    fn crossed_center(&self, mut p: Point) -> bool {
        if p.x > 128 {
            return false;
        }
        for (i, &(prev, _)) in self.history.iter().rev().enumerate() {
            let dt = p.time.wrapping_sub(prev.time);
            if dt > 4 * MS
                || prev.x < p.x
                || u32::from(prev.x - p.x) * MS > (COUNTS_PER_MS * dt).max(5 * MS)
            {
                break;
            }
            if i >= 2 && prev.x >= EDGE {
                return true;
            }
            p = prev;
        }
        false
    }

    fn push(&mut self, p: Point) {
        let age = |then| p.time.wrapping_sub(then);
        if self.last_right.is_some_and(|t| age(t) > ARM_WINDOW) {
            self.last_right = None;
        }
        if let Some(&(prev, _)) = self.history.back() {
            let dt = age(prev.time);
            let dx = p.x.abs_diff(prev.x);
            if dt == 0 || dt > ARM_WINDOW {
                self.history.clear();
                self.last_right = None;
                self.burst = None;
            } else if dt <= 2 * MS
                && dx >= 42
                && u32::from(dx) * MS > COUNTS_PER_MS * dt
                && p.y.abs_diff(prev.y) <= 10
            {
                // A large single-axis step faster than a full sweep in
                // ~7.5 ms. A normal ramp through center does not qualify.
                if p.x > prev.x {
                    if let Some(b) = &mut self.burst {
                        b.bounced = true;
                    }
                } else if prev.x > 140 && self.last_right.is_some() && self.burst.is_none() {
                    self.burst = Some(Burst {
                        start: p.time,
                        unsettled: p.time,
                        bounced: false,
                    });
                }
            }
            if self.burst.is_some() && self.crossed_center(p) {
                self.burst = None;
            }
            if let Some(b) = &mut self.burst {
                // End promptly at a quiet center or back on the right.
                // Only repeated opposite spikes justify a longer veto.
                if dx > 14 || (p.x < EDGE && p.x.abs_diff(128) > 16) {
                    b.unsettled = p.time;
                }
                let limit = if b.bounced { BURST_LIMIT } else { SINGLE_LIMIT };
                if age(b.unsettled) >= 5 * MS || age(b.start) >= limit {
                    self.burst = None;
                }
            }
        }
        if p.x >= EDGE {
            self.last_right = Some(p.time);
        }
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back((p, self.burst.is_some()));
    }

    fn correct(&self, x: i16, y: i16) -> i16 {
        if x >= 0 {
            return x;
        }
        let Some((latest, _)) = self.history.back() else {
            return x;
        };
        // SDL expands each unsigned byte to a signed 16-bit axis. Match
        // before the user's axis inversion and before any transport mapping.
        let byte = |axis: i16| ((i32::from(axis) + 32768) >> 8) as u8;
        let pair = (byte(x), byte(y));
        for (p, suspect) in self.history.iter().rev() {
            if latest.time.wrapping_sub(p.time) > 15 * MS {
                break;
            }
            if (p.x, p.y) == pair {
                return if *suspect { 0 } else { x };
            }
        }
        x
    }
}

use crate::plugins::manifest::Setting;

pub(crate) fn settings() -> Vec<Setting> {
    vec![Setting {
        key: "dualsense_lx_guard".into(),
        label: "DualSense left-stick guard".into(),
        help: "Filter false left turns during rightward Bluetooth sweeps on the primary controller. Very fast reversals may be suppressed. Applies next stream.".into(),
        kind: "boolean".into(), default: false.into(), min: None, max: None, choices: vec![],
    }]
}

pub(super) fn requested() -> bool {
    if let Some(value) = std::env::var_os("TSUKI_DUALSENSE_LX_GUARD") {
        return value == "1";
    }
    crate::plugins::preferences()
        .linked(super::Pads::MODULE)
        .is_ok_and(|c| c.get("dualsense_lx_guard").and_then(|v| v.as_bool()) == Some(true))
}

// One attempt per ownership interval, not a device open on every frame.
#[derive(Default)]
pub(super) enum Guard {
    #[default]
    Idle,
    Unavailable,
    Active(Reader),
}
impl Guard {
    pub(super) fn update(&mut self, active: bool, handle: NonNull<sys::SDL_GameController>) {
        if !active {
            *self = Self::Idle;
        } else if matches!(self, Self::Idle) {
            *self = Reader::open(handle).map_or(Self::Unavailable, Self::Active);
        }
    }
    pub(super) fn filter(&mut self, x: i16, y: i16) -> i16 {
        if let Self::Active(reader) = self {
            if let Some(value) = reader.filter(x, y) {
                return value;
            }
            *self = Self::Unavailable;
        }
        x
    }
}

pub(super) struct Reader {
    file: File,
    detector: Detector,
    last_read: Option<std::time::Instant>,
}

impl Reader {
    pub(super) fn open(handle: NonNull<sys::SDL_GameController>) -> Option<Self> {
        // SAFETY: the caller owns the open controller under the SDL lock.
        let index = unsafe {
            let h = handle.as_ptr();
            if sys::SDL_GameControllerGetVendor(h) != 0x054c
                || sys::SDL_GameControllerGetProduct(h) != 0x0ce6
            {
                return None;
            }
            let path = sys::SDL_GameControllerPath(h);
            if path.is_null() {
                return None;
            }
            CStr::from_ptr(path)
                .to_str()
                .ok()?
                .strip_prefix("/dev/hidraw")?
                .parse::<u32>()
                .ok()?
        };
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(format!("/dev/hidraw{index}"))
            .ok()?;
        eprintln!("[input] DualSense left-stick guard opened on hidraw{index}");
        Some(Self {
            file,
            detector: Detector::default(),
            last_read: None,
        })
    }

    pub(super) fn filter(&mut self, x: i16, y: i16) -> Option<i16> {
        let mut report = [0; 128];
        let now = std::time::Instant::now();
        if self
            .last_read
            .is_some_and(|t| now.duration_since(t) > std::time::Duration::from_millis(40))
        {
            self.detector = Detector::default();
            self.last_read = None;
        }
        // Bound work even on a stalled reader. Any other device format,
        // error or backlog falls back to the original SDL value.
        for _ in 0..64 {
            match self.file.read(&mut report) {
                Ok(78) if report[0] == 0x31 => {
                    self.last_read = Some(now);
                    self.detector.push(Point {
                        time: u32::from_le_bytes(report[29..33].try_into().unwrap()),
                        x: report[2],
                        y: report[3],
                    });
                }
                // A Bluetooth pad can start in simple mode before SDL
                // enables enhanced input. Never interpret these as axes.
                Ok(10) if report[0] == 1 => self.detector = Detector::default(),
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    return Some(self.detector.correct(x, y));
                }
                _ => return None,
            }
        }
        self.detector = Detector::default();
        Some(x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn axis(x: u8) -> i16 {
        (i32::from(x) * 257 - 32768) as i16
    }

    fn feed(d: &mut Detector, time: u32, x: u8, y: u8) -> i16 {
        d.push(Point { time, x, y });
        d.correct(axis(x), axis(y))
    }

    #[test]
    fn recorded_right_sweep_blocks_only_matching_left_values() {
        // Consecutive Bluetooth reports from the isolated Deck sweep.
        let mut d = Detector::default();
        for (i, x) in [255, 255, 240, 224, 160, 108, 26, 235]
            .into_iter()
            .enumerate()
        {
            let t = (i as u32) * 3750;
            let out = feed(&mut d, t, x, 82);
            assert_eq!(out, axis(x).max(0));
        }
        // SDL can still have the preceding sample after hidraw has recovered.
        assert_eq!(d.correct(axis(26), axis(82)), 0);
        assert_eq!(d.correct(axis(26), axis(90)), axis(26));
        assert_eq!(d.correct(axis(27), axis(82)), axis(27));
        assert_eq!(d.correct(i16::MAX, axis(82)), i16::MAX);
    }

    #[test]
    fn normal_crossings_and_release_are_not_delayed() {
        for duration_ms in [8u32, 10, 16, 25, 50, 100] {
            for y in [0, 82, 128, 165, 255] {
                let mut d = Detector::default();
                for i in 0..=duration_ms * 2 {
                    let x = (255 * i.abs_diff(duration_ms) / duration_ms) as u8;
                    assert_eq!(feed(&mut d, i * MS, x, y), axis(x));
                }
            }
        }
        let mut d = Detector::default();
        for (i, x) in [255, 150, 239, 212, 181, 150, 119, 88, 57, 26, 0]
            .into_iter()
            .enumerate()
        {
            assert_eq!(feed(&mut d, i as u32 * MS, x, 90), axis(x));
        }
    }

    #[test]
    fn quiet_center_and_clean_turn_end_a_confirmed_burst() {
        for tail in [vec![128; 8], vec![240, 210, 180, 150, 120, 90, 60, 30, 0]] {
            let mut d = Detector::default();
            for (i, x) in [255, 220, 60, 192, 100].into_iter().enumerate() {
                feed(&mut d, i as u32 * MS, x, 90);
            }
            assert!(d.burst.as_ref().unwrap().bounced);
            for (i, x) in tail.into_iter().enumerate() {
                assert_eq!(feed(&mut d, (i as u32 + 5) * MS, x, 90), axis(x));
            }
            assert!(d.burst.is_none());
        }
    }

    #[test]
    fn cap_veto_and_forget_discontinuous_history() {
        for (bounce, limit) in [(false, SINGLE_LIMIT), (true, BURST_LIMIT)] {
            let mut d = Detector::default();
            let at = |i: u32| (u32::MAX - 2 * MS).wrapping_add(i * MS);
            feed(&mut d, at(0), 255, 128);
            assert_eq!(feed(&mut d, at(1), 0, 128), 0);
            if bounce {
                feed(&mut d, at(2), 195, 128);
            }
            for i in 3..=limit / MS {
                assert_eq!(feed(&mut d, at(i), 0, 128), 0);
            }
            assert_eq!(feed(&mut d, at(limit / MS + 1), 0, 128), i16::MIN);
        }
        for (dt, y) in [(0, 128), (3 * MS, 128), (100 * MS, 128), (MS, 163)] {
            let mut d = Detector::default();
            feed(&mut d, 0, 255, 128);
            assert_eq!(feed(&mut d, dt, 0, y), i16::MIN);
        }
    }

    #[test]
    fn nonblocking_report_reader_uses_device_clock_and_falls_back() {
        use std::os::{fd::OwnedFd, unix::net::UnixDatagram};
        let (rx, tx) = UnixDatagram::pair().unwrap();
        rx.set_nonblocking(true).unwrap();
        let mut reader = Reader {
            file: File::from(OwnedFd::from(rx)),
            detector: Detector::default(),
            last_read: None,
        };
        let send = |ms: u32, x: u8| {
            let mut b = [0u8; 78];
            b[0] = 0x31;
            b[2] = x;
            b[3] = 100;
            b[29..33].copy_from_slice(&(ms * MS).to_le_bytes());
            tx.send(&b).unwrap();
        };
        tx.send(&[1; 10]).unwrap();
        send(1, 255);
        send(2, 0);
        assert_eq!(reader.filter(i16::MIN, axis(100)), Some(0));
        send(3, 255);
        send(40, 0);
        assert_eq!(reader.filter(i16::MIN, axis(100)), Some(i16::MIN));
        tx.send(&[1; 64]).unwrap();
        assert_eq!(reader.filter(i16::MIN, axis(100)), None);
        let mut guard = Guard::Active(reader);
        guard.update(false, NonNull::dangling());
        assert!(matches!(guard, Guard::Idle));
        assert_eq!(guard.filter(i16::MIN, axis(100)), i16::MIN);
    }
}
