//! User-selected gamepad pointer. Keep fractional movement across polls
//! so that device polling frequency does not control cursor speed.
use std::time::Instant;

#[derive(Default)]
pub struct GamepadPointer {
    last: Option<Instant>,
    remainder: [f64; 2],
    arrows: u32,
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct PointerStep {
    pub movement: [i16; 2],
    pub scroll: [i8; 2],
    pub buttons: [bool; 5],
}

impl GamepadPointer {
    pub fn step(
        &mut self,
        now: Instant,
        left: [i16; 2],
        right: [i16; 2],
        buttons: u32,
    ) -> PointerStep {
        let elapsed = self.last.replace(now).map_or(0.0, |last| {
            now.saturating_duration_since(last).as_secs_f64().min(0.05)
        });
        let strength = |[x, y]: [i16; 2]| u32::from(x.unsigned_abs()) + u32::from(y.unsigned_abs());
        let axes = if strength(left) > strength(right) {
            left
        } else {
            right
        };
        let movement = std::array::from_fn(|i| {
            // Cubic response with a central dead zone and a peak of
            // 1240 logical pixels per second. The screen's Y axis is down.
            let axis = f64::from(axes[i]) / 32768.0;
            let speed = (axis.abs().powi(3) * 1280.0 - 40.0).max(0.0);
            let velocity = speed.copysign(if i == 0 { axis } else { -axis });
            let amount = self.remainder[i] + elapsed * velocity;
            self.remainder[i] = amount.fract();
            amount as i16
        });
        let edge = buttons & !self.arrows;
        self.arrows = buttons & 15;
        let scroll = [
            i8::from(edge & 8 != 0) - i8::from(edge & 4 != 0),
            i8::from(edge & 1 != 0) - i8::from(edge & 2 != 0),
        ];
        PointerStep {
            movement,
            scroll,
            buttons: [0x1000, 0x4000, 0x2000, 0x100, 0x200].map(|mask| buttons & mask != 0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn both_sticks_use_elapsed_time_and_never_accumulate_a_focus_gap() {
        let start = Instant::now();
        for step in [1, 2, 4, 10, 20] {
            let mut p = GamepadPointer::default();
            let mut total = 0;
            for t in (0..=200).step_by(step) {
                let next = p.step(start + Duration::from_millis(t), [0, 0], [i16::MIN, 0], 0);
                total += next.movement[0];
            }
            assert!((-248..=-247).contains(&total));
            let later = start + Duration::from_secs(3);
            assert_eq!(p.step(later, [0, i16::MIN], [200, 0], 0).movement, [0, 62]);
            assert_eq!(p.step(later, [5000, 0], [0, 0], 0), PointerStep::default());
        }
    }

    #[test]
    fn pointer_uses_mapped_clicks_and_one_tick_per_dpad_press() {
        let mut p = GamepadPointer::default();
        let mut read = |b| p.step(Instant::now(), [0; 2], [0; 2], b);
        let first = read(0x7309);
        assert_eq!(first.buttons, [true; 5]);
        assert_eq!(first.scroll, [1, 1]);
        assert_eq!(read(0x7309).scroll, [0; 2]);
        assert_eq!(read(0x4006).buttons, [false, true, false, false, false]);
        assert_eq!(read(0), PointerStep::default());
        assert_eq!(read(6).scroll, [-1, -1]);
    }
}
