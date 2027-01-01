//! A private, linked Tsuki controller plugin. The client owns SDL, device
//! identity and all I/O. Each open controller gets a separate SDK hook chain.
#![forbid(unsafe_code)]
use std::collections::VecDeque;

pub const ID: &str = "core.dualsense-guard";
pub const NAME: &str = "DualSense Stick Guard";
pub const VERSION: &str = "1.2.3";
pub const DEFAULT_SPEED: u32 = 34;
pub const MIN_SPEED: u32 = 28;
pub const MAX_SPEED: u32 = 50;

/// Only the left stick enters this private hook. Clock units are DualSense
/// sensor ticks. Raw reports give context and are never forwarded as input.
#[derive(Clone, Copy)]
pub enum Sample {
    Raw {
        time: u32,
        x: u8,
        y: u8,
    },
    Mapped {
        x: i16,
        y: i16,
    },
    /// Linux sends only changed axes. Both kinds use the same monotonic
    /// clock in 3 MHz units so expiry still advances while the pad is still.
    Change {
        time: u32,
        x: u8,
        y: u8,
    },
    Poll {
        time: u32,
        x: i16,
        y: i16,
    },
    Reset,
}

// One linked provider per attachment. An absent hook leaves the sample untouched.
#[derive(Default)]
pub struct StickHooks(Option<Detector>);

pub fn install(hooks: &mut StickHooks, speed: u32) {
    hooks.0 = Some(Detector::new(speed));
}

pub fn dispatch(hooks: &mut StickHooks, sample: Sample) -> i16 {
    let Some(detector) = &mut hooks.0 else {
        return match sample {
            Sample::Mapped { x, .. } | Sample::Poll { x, .. } => x,
            _ => 0,
        };
    };
    match sample {
        Sample::Raw { time, x, y } => detector.push(Point { time, x, y }),
        Sample::Change { time, x, y } => detector.change(Point { time, x, y }),
        Sample::Poll { time, x, y } => {
            detector.expire_hold(time);
            return detector.correct_at(x, y, Some(time));
        }
        Sample::Reset => detector.clear(),
        Sample::Mapped { x, y } => return detector.correct(x, y),
    }
    0
}

// DualSense sensor timestamps wrap at 32 bits and tick three times per us.
// Use device time: a delayed viewer can drain many reports in one iteration.
const MS: u32 = 3000;
// Keep classified pairs beyond a scheduler stall. This is only a lookback
// for an exact SDL pair, not a delay or an extension to either burst limit.
const MATCH_WINDOW: u32 = 50 * MS;
const REPORTS: usize = 64;
const MOTION_POINTS: usize = 24;
const EDGE: u8 = 212;
const ARM_WINDOW: u32 = 12 * MS;
// Isolated drops in the right-edge sweep lasted up to ~33 ms. The
// oscillating case stayed across center for ~380 ms. Neither timer can
// be extended by a held sample, including repeated full-scale values.
const SINGLE_LIMIT: u32 = 40 * MS;
// Multi-step failures in the Bluetooth sweep held left for 160–185 ms.
// Keep the shorter deadline for uncorroborated single jumps.
const IRREGULAR_LIMIT: u32 = 220 * MS;
const FOLLOWUP_WINDOW: u32 = 180 * MS;
const BURST_LIMIT: u32 = 450 * MS;
// A single bounce still has the original deadline. Two or more large,
// rapid rightward rebounds can sustain a longer train, bounded from
// both its onset and its last independently observed rebound.
const TRAIN_LIMIT: u32 = 750 * MS;

#[derive(Clone, Copy)]
struct Point {
    time: u32,
    x: u8,
    y: u8,
}

struct Burst {
    start: u32,
    unsettled: u32,
    irregular: bool,
    bounced: bool,
    strong_returns: u8,
    last_return: u32,
}

impl Burst {
    fn expired(&self, time: u32) -> bool {
        if self.strong_returns >= 2 {
            return time.wrapping_sub(self.start) >= TRAIN_LIMIT
                || time.wrapping_sub(self.last_return) >= BURST_LIMIT;
        }
        let limit = if self.bounced {
            BURST_LIMIT
        } else if self.irregular {
            IRREGULAR_LIMIT
        } else {
            SINGLE_LIMIT
        };
        time.wrapping_sub(self.start) >= limit
    }
}

struct Detector {
    speed: u32,
    held: Option<Point>,
    last_right: Option<u32>,
    rebound: Option<u32>,
    fault: Option<Point>,
    burst: Option<Burst>,
    // Motion state may settle before the viewer consumes a pending SDL
    // pair. Retain classifications independently of the active burst.
    history: VecDeque<Point>,
    reports: VecDeque<(Point, bool)>,
}

impl Detector {
    fn new(speed: u32) -> Self {
        Self {
            speed: speed.clamp(MIN_SPEED, MAX_SPEED),
            held: None,
            last_right: None,
            rebound: None,
            fault: None,
            burst: None,
            history: VecDeque::with_capacity(MOTION_POINTS),
            reports: VecDeque::with_capacity(REPORTS),
        }
    }

    fn clear(&mut self) {
        self.held = None;
        self.reports.clear();
        self.forget_history();
    }

    fn forget_history(&mut self) {
        self.history.clear();
        self.last_right = None;
        self.rebound = None;
        self.fault = None;
        self.burst = None;
    }

    // A deliberate turn can accelerate through the middle. Even when a
    // middle step exceeds the configured jump speed, let a smooth path
    // from the edge cross center without waiting for the next sample.
    fn crossed_center(&self, mut p: Point) -> bool {
        if p.x > 128 {
            return false;
        }
        let end = p.time;
        let mut ordinary = true;
        let mut moving = 0;
        let mut steady = true;
        for (i, &prev) in self.history.iter().rev().enumerate() {
            let dt = p.time.wrapping_sub(prev.time);
            if dt == 0 || dt > 4 * MS || prev.x < p.x || end.wrapping_sub(prev.time) > ARM_WINDOW {
                break;
            }
            let dx = u32::from(prev.x - p.x);
            if dx * MS > (50 * dt).max(5 * MS) {
                break;
            }
            ordinary &= dx * MS <= (self.speed * dt).max(5 * MS);
            moving += usize::from(dx >= 6);
            if p.x < 210 && dx < 5 && dt >= MS / 2 {
                steady = false;
            }
            if (ordinary && i >= 2 && prev.x >= EDGE)
                || (steady
                    && moving >= 2
                    && prev.x >= 240
                    && end.wrapping_sub(prev.time) >= 3 * MS
                    && self
                        .history
                        .iter()
                        .rev()
                        .skip(i + 1)
                        .take_while(|v| end.wrapping_sub(v.time) <= ARM_WINDOW)
                        .all(|v| v.x >= 220))
            {
                return true;
            }
            p = prev;
        }
        false
    }

    // The horizontal axis can drop in several smaller steps with a
    // rebound in the middle. Require two fast drops separated by a rise,
    // a recent right edge, and very little total vertical movement.
    fn oscillation(&self, mut p: Point) -> bool {
        if p.x >= 128 || self.last_right.is_none() {
            return false;
        }
        let end = p;
        let mut fall = false;
        let mut rise = false;
        let mut both = false;
        for &prev in self.history.iter().rev() {
            let dt = p.time.wrapping_sub(prev.time);
            if dt == 0
                || dt > 3 * MS
                || end.time.wrapping_sub(prev.time) > 10 * MS
                || prev.y.abs_diff(end.y) > 8
            {
                break;
            }
            let dx = prev.x.saturating_sub(p.x);
            if dx >= 26 && 4 * u32::from(dx) * MS >= 3 * self.speed * dt {
                both |= rise;
                fall = true;
            } else if fall && p.x.saturating_sub(prev.x) >= 16 {
                rise = true;
            }
            if both && prev.x >= EDGE && prev.x - end.x >= 100 {
                return true;
            }
            p = prev;
        }
        false
    }

    // No EV_ABS traffic means the kernel still holds the previous state.
    // Keep an already confirmed burst through a held left value, but never
    // extend its deadline. SYN_DROPPED and device loss discard this detector.
    fn expire_hold(&mut self, time: u32) {
        let Some(&last) = self.history.back() else {
            return;
        };
        let held = time.wrapping_sub(last.time);
        let settled = last.x >= EDGE || last.x.abs_diff(128) <= 16;
        if self
            .burst
            .as_ref()
            .is_some_and(|b| b.expired(time) || (settled && held >= 5 * MS))
            || (self.burst.is_none() && held > MATCH_WINDOW)
        {
            self.forget_history();
            if held > MATCH_WINDOW {
                self.reports.clear();
            }
        }
    }

    fn change(&mut self, p: Point) {
        // On evdev a quiet stick emits no reports. An uninterrupted jump
        // from a held right edge to deep left with no intermediate event
        // is still a single step. A new fd or SYN_DROPPED loses the anchor.
        let jump = self.held.is_some_and(|last| {
            last.x >= EDGE
                && p.x <= 80
                && last.y.abs_diff(p.y) <= 8
                && u32::from(last.x - p.x) >= 3 * self.speed
                && p.time.wrapping_sub(last.time) > 2 * MS
        });
        self.expire_hold(p.time);
        if self.burst.is_some()
            && self
                .history
                .back()
                .is_some_and(|last| p.time.wrapping_sub(last.time) > ARM_WINDOW && last.x < 112)
        {
            // Discard old pairs before considering the next changed value.
            self.history.clear();
            self.last_right = None;
        }
        self.push(p);
        self.held = Some(p);
        if jump && self.burst.is_none() {
            self.start_burst(p.time);
            self.reports.back_mut().unwrap().1 = true;
        }
    }

    fn start_burst(&mut self, time: u32) {
        self.burst = Some(Burst {
            start: time,
            unsettled: time,
            irregular: false,
            bounced: false,
            strong_returns: 0,
            last_return: time,
        });
    }

    // A partial dip can recur just after a strong bounce. Only flag
    // shallow left values on an uneven descent from the far edge.
    // A smooth turn, deeper leftward travel, or leaving the short
    // lookback passes immediately. Never extend the main burst here.
    fn repeated_dip(&self, mut p: Point) -> bool {
        if !(96..128).contains(&p.x)
            || !self
                .rebound
                .is_some_and(|t| p.time.wrapping_sub(t) <= 220 * MS)
        {
            return false;
        }
        let end = p;
        let mut drop = false;
        let mut pause = false;
        for &prev in self.history.iter().rev() {
            let dt = p.time.wrapping_sub(prev.time);
            if dt == 0
                || dt > 3 * MS
                || end.time.wrapping_sub(prev.time) > 16 * MS
                || end.y.abs_diff(prev.y) > 32
                || prev.x < 96
            {
                break;
            }
            let dx = prev.x.saturating_sub(p.x);
            if dx >= 24 && 2 * u32::from(dx) * MS > self.speed * dt {
                if pause && prev.x >= 240 && prev.x - end.x >= 120 {
                    return true;
                }
                drop = true;
            } else if drop && dx <= 12 && p.x >= 180 && dt >= MS {
                pause = true;
            }
            p = prev;
        }
        false
    }

    // A damaged track can cross center in several steps. Require a recent
    // right edge, stable vertical position and a disrupted descent (a rebound,
    // an abrupt speed change, or a step faster than a clean crossing). Never
    // decide from elapsed time or horizontal distance alone.
    fn irregular_drop(&self, mut p: Point) -> bool {
        if p.x >= 128 {
            return false;
        }
        let end = p;
        let mut peak = 0;
        let mut later: Option<u32> = None;
        let mut steps = 0;
        let mut jagged = false;
        for (i, &prev) in self.history.iter().rev().enumerate() {
            let dt = p.time.wrapping_sub(prev.time);
            if dt == 0
                || dt > 4 * MS
                || end.time.wrapping_sub(prev.time) > 30 * MS
                || prev.y.abs_diff(end.y) > 10
            {
                break;
            }
            let dx = prev.x.saturating_sub(p.x);
            let rate = u32::from(dx) * MS / dt;
            steps += usize::from(dx >= 12);
            if p.x.saturating_sub(prev.x) >= 12
                || (p.x >= 96
                    && prev.x < EDGE
                    && later.is_some_and(|v| rate.abs_diff(v) >= 16 && rate.max(v) >= 36))
            {
                jagged = true;
            }
            peak = peak.max(rate);
            if prev.x >= EDGE {
                if i == 0 {
                    return false;
                }
                let mut high = prev.x;
                let noisy_edge = self
                    .history
                    .iter()
                    .rev()
                    .skip(i + 1)
                    .take_while(|v| v.x >= 180 && prev.time.wrapping_sub(v.time) <= 14 * MS)
                    .any(|v| {
                        high = high.max(v.x);
                        high - v.x >= 9
                    });
                return steps >= 2
                    && prev.x - end.x >= 96
                    && peak >= self.speed
                    && (jagged || peak >= 51 || noisy_edge);
            }
            later = Some(rate);
            p = prev;
        }
        false
    }

    // After a verified edge fault, a partial rebound may stop near center.
    // A new rapid dip can then occur without crossing the right edge again.
    // Only a fresh edge fault renews the eligibility window, never a dip.
    fn followup_drop(&self, end: Point) -> bool {
        let Some(anchor) = self.fault else {
            return false;
        };
        if self.last_right.is_some() || end.x >= 112 || end.y.abs_diff(anchor.y) > 16 {
            return false;
        }
        let mut p = end;
        let mut fast = false;
        for &prev in self.history.iter().rev() {
            let dt = p.time.wrapping_sub(prev.time);
            if dt == 0
                || dt > 2 * MS
                || end.time.wrapping_sub(prev.time) > 7 * MS
                || prev.y.abs_diff(end.y) > 6
                || prev.x < p.x
            {
                break;
            }
            let dx = prev.x - p.x;
            fast |= dx >= 20 && u32::from(dx) * 3 * MS >= 2 * self.speed * dt;
            if fast && prev.x >= 100 && prev.x - end.x >= 40 {
                return true;
            }
            p = prev;
        }
        false
    }

    // Opposite X at nearly constant Y is not sufficient: a deliberate turn
    // also crosses its mirror image. Require an edge and either a hitch near
    // center or an abrupt preceding bounce from deep left, on the same track.
    fn mirrored_snap(&self, end: Point) -> bool {
        if end.x > 103 || self.last_right.is_none() {
            return false;
        }
        let mut p = end;
        let mut mirror = false;
        let mut fast = false;
        let mut hitch = false;
        for &prev in self.history.iter().rev() {
            let dt = p.time.wrapping_sub(prev.time);
            let age = end.time.wrapping_sub(prev.time);
            if dt == 0 || dt > 3 * MS || age > 12 * MS || prev.y.abs_diff(end.y) > 8 {
                break;
            }
            if p.x >= EDGE && mirror && prev.x <= 80 && dt <= 2 * MS {
                return true;
            }
            let dx = prev.x.saturating_sub(p.x);
            if prev.x < 144 && prev.x >= 112 && prev.x.abs_diff(p.x) <= 4 && fast {
                hitch = true;
            }
            fast |= dx >= 18 && u32::from(dx) * 3 * MS >= 2 * self.speed * dt;
            if age <= 6 * MS && prev.x >= 152 && (255 - prev.x).abs_diff(end.x) <= 20 {
                mirror = true;
            }
            if prev.x >= EDGE && mirror && hitch {
                return true;
            }
            p = prev;
        }
        false
    }

    fn push(&mut self, p: Point) {
        let age = |then| p.time.wrapping_sub(then);
        if self.fault.is_some_and(|v| age(v.time) > FOLLOWUP_WINDOW) {
            self.fault = None;
        }
        if self.rebound.is_some_and(|t| age(t) > 220 * MS) {
            self.rebound = None;
        }
        if self.last_right.is_some_and(|t| age(t) > ARM_WINDOW) {
            self.last_right = None;
        }
        if let Some(&prev) = self.history.back() {
            let dt = age(prev.time);
            let dx = p.x.abs_diff(prev.x);
            if dt == 0 || dt > MATCH_WINDOW {
                self.clear();
            } else if dt > ARM_WINDOW {
                self.forget_history();
            } else {
                // A longer interval requires a much larger single-axis step
                // and an established history. A strong return can move Y a
                // little too, particularly on a diagonal right-edge sweep.
                let large = dx >= 100 && self.history.len() >= 3;
                let gap_ok =
                    dt <= 2 * MS || (large && dt <= 3 * MS) || (large && dx >= 150 && dt <= 5 * MS);
                let dy = p.y.abs_diff(prev.y);
                let fast = dx >= 42 && u32::from(dx) * MS > self.speed * dt;
                if fast && gap_ok && (dy <= 10 || (large && dy <= 24 && dx >= 5 * dy)) {
                    if p.x > prev.x {
                        if let Some(b) = &mut self.burst {
                            if !b.expired(p.time) {
                                b.bounced = true;
                                if large && p.x >= 160 {
                                    b.strong_returns = b.strong_returns.saturating_add(1);
                                    b.last_return = p.time;
                                    self.rebound = Some(p.time);
                                    self.fault = Some(p);
                                }
                            }
                        }
                    } else if prev.x > 140 && self.last_right.is_some() && self.burst.is_none() {
                        self.start_burst(p.time);
                    }
                }
            }
            if self.burst.is_none() && self.oscillation(p) {
                self.start_burst(p.time);
            }
            if self.irregular_drop(p) {
                if self.burst.is_none() {
                    self.start_burst(p.time);
                }
                if let Some(b) = &mut self.burst {
                    b.irregular = true;
                }
            } else if self.burst.is_some() && self.crossed_center(p) {
                self.burst = None;
            }
            if self.burst.is_some() && p.x < 128 && self.last_right.is_some() {
                self.fault = Some(p);
            } else if self.burst.is_none() && (self.followup_drop(p) || self.mirrored_snap(p)) {
                self.start_burst(p.time);
            }
            if let Some(b) = &mut self.burst {
                // End promptly at a quiet center or back on the right.
                // Neither held reports nor repeated classifications reset the deadline.
                if dx > 14 || (p.x < EDGE && p.x.abs_diff(128) > 16) {
                    b.unsettled = p.time;
                }
                if age(b.unsettled) >= 5 * MS || b.expired(p.time) {
                    self.burst = None;
                }
            }
        }
        if p.x >= EDGE {
            self.last_right = Some(p.time);
        }
        let suspect = self.burst.is_some() || self.repeated_dip(p);
        if self.history.len() == MOTION_POINTS {
            self.history.pop_front();
        }
        self.history.push_back(p);
        if self.reports.len() == REPORTS {
            self.reports.pop_front();
        }
        self.reports.push_back((p, suspect));
    }

    fn correct(&self, x: i16, y: i16) -> i16 {
        self.correct_at(x, y, None)
    }
    fn correct_at(&self, x: i16, y: i16, now: Option<u32>) -> i16 {
        if x >= 0 {
            return x;
        }
        let Some((latest, _)) = self.reports.back() else {
            return x;
        };
        // SDL expands each unsigned byte to a signed 16-bit axis. Match
        // before the user's axis inversion and before any transport mapping.
        let byte = |axis: i16| ((i32::from(axis) + 32768) >> 8) as u8;
        let pair = (byte(x), byte(y));
        let reference = now.unwrap_or(latest.time);
        for (i, (p, suspect)) in self.reports.iter().rev().enumerate() {
            let held = i == 0 && now.is_some() && self.burst.is_some();
            if !held && reference.wrapping_sub(p.time) > MATCH_WINDOW {
                break;
            }
            if (p.x, p.y) == pair {
                // A real, newer observation always takes priority. Respect
                // the expiry of a held evdev value even if no event follows.
                if i == 0 && now.is_some() && self.burst.is_none() {
                    return x;
                }
                return if *suspect { 0 } else { x };
            }
        }
        x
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
        let mut d = Detector::new(DEFAULT_SPEED);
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
    fn irregular_bluetooth_descent_outlasts_a_single_spike_but_expires() {
        // The paired stick sweeps right, then falls through center in steps.
        let mut d = Detector::new(28);
        let start = u32::MAX - 60 * MS;
        let at = |ms: u32| start.wrapping_add(ms * MS);
        for (i, x) in [249, 250, 232, 232, 186, 147, 106, 24, 5, 0]
            .into_iter()
            .enumerate()
        {
            let out = feed(&mut d, at(i as u32), x, 91);
            if x <= 24 {
                assert_eq!(out, 0);
            }
        }
        for i in 10..=195 {
            assert_eq!(feed(&mut d, at(i), 0, 91), 0);
        }
        // Continued reports cannot make a held direction disappear forever.
        for i in 196..240 {
            feed(&mut d, at(i), 0, 91);
        }
        assert_eq!(feed(&mut d, at(240), 0, 91), i16::MIN);
    }

    #[test]
    fn partial_dip_needs_a_recent_fault_on_the_same_vertical_track() {
        for (age, y, expected) in [(60, 123, 0), (60, 170, axis(53)), (230, 123, axis(53))] {
            let mut d = Detector::new(28);
            for (i, x) in [255, 0, 255].into_iter().enumerate() {
                feed(&mut d, i as u32 * MS, x, 123);
            }
            for i in 3..age {
                feed(&mut d, i * MS, 128, 123);
            }
            for (i, x) in [109, 108, 106, 86, 65].into_iter().enumerate() {
                feed(&mut d, (age + i as u32) * MS, x, y);
            }
            assert_eq!(feed(&mut d, (age + 5) * MS, 53, y), expected);
        }
    }

    #[test]
    fn mirrored_swaps_require_a_hitch_or_an_abrupt_rebound() {
        // Approximate device intervals from the two residual Deck reversals.
        let run = |points: &[(u32, u8)], vertical: bool| {
            let mut d = Detector::new(28);
            let mut time = u32::MAX - 5 * MS;
            let mut out = 0;
            for &(half_ms, x) in points {
                time = time.wrapping_add(half_ms * MS / 2);
                out = feed(&mut d, time, x, if vertical && x < 110 { 155 } else { 135 });
            }
            out
        };
        let hitch = [
            (0, 228),
            (3, 188),
            (3, 166),
            (4, 150),
            (4, 119),
            (2, 117),
            (2, 97),
        ];
        let bounce = [(0, 73), (2, 212), (2, 188), (3, 152), (3, 116), (2, 86)];
        assert_eq!(run(&hitch, false), 0);
        assert_eq!(run(&bounce, false), 0);
        assert_eq!(run(&hitch, true), axis(97));
        assert_eq!(run(&bounce[1..], false), axis(86));
        assert_eq!(
            run(
                &[(0, 228), (3, 188), (3, 166), (4, 150), (4, 119), (2, 97)],
                false
            ),
            axis(97)
        );
    }

    #[test]
    fn normal_crossings_and_release_are_not_delayed() {
        for duration_ms in [8u32, 10, 16, 25, 50, 100] {
            for y in [0, 82, 128, 165, 255] {
                let mut d = Detector::new(DEFAULT_SPEED);
                for i in 0..=duration_ms * 2 {
                    let x = (255 * i.abs_diff(duration_ms) / duration_ms) as u8;
                    assert_eq!(feed(&mut d, i * MS, x, y), axis(x));
                }
            }
        }
        let mut d = Detector::new(DEFAULT_SPEED);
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
            let mut d = Detector::new(DEFAULT_SPEED);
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
            let mut d = Detector::new(DEFAULT_SPEED);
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
            let mut d = Detector::new(DEFAULT_SPEED);
            feed(&mut d, 0, 255, 128);
            assert_eq!(feed(&mut d, dt, 0, y), i16::MIN);
        }
    }

    #[test]
    fn activation_reset_and_independent_controller_state() {
        let mut a = StickHooks::default();
        let mut b = StickHooks::default();
        let mapped = Sample::Mapped {
            x: axis(26),
            y: axis(82),
        };
        let jump = |hooks: &mut StickHooks| {
            dispatch(
                hooks,
                Sample::Raw {
                    time: 0,
                    x: 255,
                    y: 82,
                },
            );
            dispatch(
                hooks,
                Sample::Raw {
                    time: 3750,
                    x: 26,
                    y: 82,
                },
            );
            dispatch(hooks, mapped)
        };
        assert_eq!(jump(&mut a), axis(26));
        install(&mut a, DEFAULT_SPEED);
        install(&mut b, DEFAULT_SPEED);
        assert_eq!(jump(&mut a), 0);
        assert_eq!(dispatch(&mut b, mapped), axis(26));
        dispatch(&mut a, Sample::Reset);
        assert_eq!(dispatch(&mut a, mapped), axis(26));
    }

    #[test]
    fn threshold_changes_only_borderline_drops() {
        for (speed, expected) in [(34, 0), (50, axis(105))] {
            let mut hooks = StickHooks::default();
            install(&mut hooks, speed);
            for (i, x) in [220, 190, 155, 105].into_iter().enumerate() {
                dispatch(
                    &mut hooks,
                    Sample::Raw {
                        time: i as u32 * 3750,
                        x,
                        y: 80,
                    },
                );
            }
            assert_eq!(
                dispatch(
                    &mut hooks,
                    Sample::Mapped {
                        x: axis(105),
                        y: axis(80)
                    }
                ),
                expected
            );
        }
    }

    #[test]
    fn changed_axes_preserve_a_burst_but_held_left_cannot_refresh_its_deadline() {
        let mut hooks = StickHooks::default();
        install(&mut hooks, DEFAULT_SPEED);
        let at = |t: u32| (u32::MAX - 5 * MS).wrapping_add(t * MS);
        let changed = |ms, x| Sample::Change {
            time: at(ms),
            x,
            y: 123,
        };
        let poll = |ms, x| Sample::Poll {
            time: at(ms),
            x: axis(x),
            y: axis(123),
        };
        for (ms, x) in [
            (0, 255),
            (1, 0),
            (2, 159),
            (3, 0),
            (66, 3),
            (67, 51),
            (68, 159),
            (69, 107),
            (70, 0),
            (161, 5),
        ] {
            dispatch(&mut hooks, changed(ms, x));
            assert_eq!(dispatch(&mut hooks, poll(ms, x)), axis(x).max(0));
        }
        assert_eq!(dispatch(&mut hooks, poll(450, 5)), 0);
        assert_eq!(dispatch(&mut hooks, poll(451, 5)), axis(5));
        for (ms, x) in [(500, 255), (501, 0)] {
            dispatch(&mut hooks, changed(ms, x));
        }
        assert_eq!(dispatch(&mut hooks, poll(540, 0)), 0);
        assert_eq!(dispatch(&mut hooks, poll(541, 0)), axis(0));
    }

    #[test]
    fn change_source_still_accepts_true_turns_and_drops_stale_pairs() {
        let mut hooks = StickHooks::default();
        install(&mut hooks, DEFAULT_SPEED);
        for (ms, x) in [
            (0, 255),
            (1, 15),
            (2, 245),
            (12, 210),
            (13, 180),
            (14, 150),
            (15, 120),
            (16, 90),
            (17, 60),
            (18, 30),
            (19, 0),
        ] {
            dispatch(
                &mut hooks,
                Sample::Change {
                    time: ms * MS,
                    x,
                    y: 90,
                },
            );
            let out = dispatch(
                &mut hooks,
                Sample::Poll {
                    time: ms * MS,
                    x: axis(x),
                    y: axis(90),
                },
            );
            assert_eq!(out, if ms == 1 { 0 } else { axis(x) });
        }
    }
    #[test]
    fn queued_reversal_expires_and_newer_clean_match_wins() {
        let mut d = Detector::new(DEFAULT_SPEED);
        let at = |ms: u32| (u32::MAX - 10 * MS).wrapping_add(ms * MS);
        for ms in 0..=51 {
            let x = if ms == 1 { 34 } else { 255 };
            feed(&mut d, at(ms), x, 82);
        }
        assert_eq!(d.correct(axis(34), axis(82)), 0);
        assert_eq!(d.correct(axis(34), axis(83)), axis(34));
        feed(&mut d, at(52), 255, 82);
        assert_eq!(d.correct(axis(34), axis(82)), axis(34));
        for (n, x) in [255, 34, 255, 255, 255, 225, 195, 165, 135, 105, 75, 45, 34]
            .into_iter()
            .enumerate()
        {
            feed(&mut d, at(60 + n as u32), x, 82);
        }
        assert_eq!(d.correct(axis(34), axis(82)), axis(34));
    }

    #[test]
    fn catches_split_drops_only_with_a_rebound_and_stable_vertical_axis() {
        let run = |xs: &[u8], dy: u8, speed| {
            let mut d = Detector::new(speed);
            xs.iter()
                .enumerate()
                .map(|(i, &x)| feed(&mut d, i as u32 * MS, x, 80 + dy * i as u8))
                .last()
                .unwrap()
        };
        let drops = [255, 224, 189, 209, 177, 142, 110];
        assert_eq!(run(&drops, 0, 34), 0);
        assert_eq!(run(&drops, 4, 34), axis(110));
        assert_eq!(run(&drops, 0, 50), axis(110));
        assert_eq!(run(&[255, 224, 189, 179, 147, 110], 0, 34), axis(110));
    }

    #[test]
    fn accelerating_turn_through_center_is_immediate() {
        for step in [500u32, 1000, 1250, 1500, 2000] {
            for duration in [8000u32, 10000, 12000, 16000, 25000, 50000] {
                let mut d = Detector::new(DEFAULT_SPEED);
                for t in (0..=duration + step * 3).step_by(step as usize) {
                    let f = (t as f64 / duration as f64).min(1.0);
                    let x = (255.0 * (1.0 - f * f * (3.0 - 2.0 * f))).round() as u8;
                    assert_eq!(
                        feed(&mut d, t * 3, x, 117),
                        axis(x),
                        "step={step} duration={duration} t={t}"
                    );
                }
            }
        }
    }

    #[test]
    fn sparse_event_after_a_held_edge_has_no_ghost_after_reset() {
        let mut hooks = StickHooks::default();
        install(&mut hooks, DEFAULT_SPEED);
        let change = |ms: u32, x| Sample::Change {
            time: ms * MS,
            x,
            y: 128,
        };
        let poll = |ms: u32, x| Sample::Poll {
            time: ms * MS,
            x: axis(x),
            y: axis(128),
        };
        dispatch(&mut hooks, change(1, 250));
        assert_eq!(dispatch(&mut hooks, poll(500, 250)), axis(250));
        dispatch(&mut hooks, change(700, 30));
        assert_eq!(dispatch(&mut hooks, poll(700, 30)), 0);
        assert_eq!(dispatch(&mut hooks, poll(740, 30)), axis(30));
        dispatch(&mut hooks, change(810, 250));
        dispatch(&mut hooks, Sample::Reset);
        dispatch(&mut hooks, change(900, 30));
        assert_eq!(dispatch(&mut hooks, poll(900, 30)), axis(30));
    }

    #[test]
    fn missing_bluetooth_intervals_require_established_large_fast_drop() {
        for (gap, x, y, block) in [
            (4, 84, 151, true),
            (4, 110, 151, false),
            (6, 0, 151, false),
            (4, 84, 115, false),
        ] {
            let mut d = Detector::new(DEFAULT_SPEED);
            for i in 0..4 {
                feed(&mut d, i * MS, 255, 156);
            }
            let out = feed(&mut d, (gap + 3) * MS, x, y);
            assert_eq!(out, if block { 0 } else { axis(x) });
        }
    }

    #[test]
    fn rebound_train_covers_long_recording_but_stops_without_new_evidence() {
        for (rebounds, end) in [
            (vec![6], 451),
            (vec![6, 211], 661),
            (vec![6, 211, 410], 751),
        ] {
            let mut d = Detector::new(DEFAULT_SPEED);
            let start = u32::MAX - 300 * MS;
            for i in 0..=end {
                let x = if i == 0 || rebounds.contains(&i) {
                    255
                } else {
                    16
                };
                let out = feed(
                    &mut d,
                    start.wrapping_add(i * MS),
                    x,
                    if x == 255 && i > 0 { 161 } else { 144 },
                );
                assert_eq!(
                    out,
                    if x == 255 || i == end { axis(x) } else { 0 },
                    "ms {i}"
                );
            }
        }
    }

    #[test]
    fn recent_rebound_requires_uneven_dip_and_allows_deeper_turn() {
        for active in [false, true] {
            let mut d = Detector::new(DEFAULT_SPEED);
            for (i, x) in [255, 255, 255, if active { 20 } else { 255 }, 255]
                .into_iter()
                .enumerate()
            {
                feed(&mut d, i as u32 * MS, x, 114);
            }
            for i in 5..150 {
                feed(&mut d, i * MS, 255, 114);
            }
            for (i, x) in [
                217, 207, 178, 153, 118, 107, 107, 100, 106, 109, 117, 119, 90, 55, 0,
            ]
            .into_iter()
            .enumerate()
            {
                let out = feed(
                    &mut d,
                    (150 + i as u32) * MS,
                    x,
                    if x < 128 { 87 } else { 114 },
                );
                assert_eq!(
                    out,
                    if active && (96..128).contains(&x) {
                        0
                    } else {
                        axis(x)
                    }
                );
            }
        }
    }
}
