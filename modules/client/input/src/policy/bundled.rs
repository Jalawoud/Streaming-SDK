//! Stateless playback policy. This file also builds as the standalone provider.
use super::{Frame, Motion, Motors};

pub extern "C" fn disconnect(buttons: u32) -> u8 {
    const CHORD: u32 = 0x0010 | 0x0020 | 0x0100 | 0x0200; // Start+Back+LB+RB
    u8::from(buttons & CHORD == CHORD)
}

pub extern "C" fn controller(frame: Frame) -> Motion {
    controller_with(frame, 6000, 3500, 750)
}

pub fn controller_with(frame: Frame, dead_zone: u16, divisor: i16, hold_ms: u16) -> Motion {
    const STATS: u32 = 0x0020 | 0x0100 | 0x0200 | 0x4000; // Back+LB+RB+X
    let mut out = Motion::default();
    if frame.buttons & STATS == STATS {
        out.stats = 1;
        return out;
    }
    if frame.enabled == 0 {
        return out;
    }
    // Forward Start as a normal button. Toggle only on release after a long hold.
    out.hold = u8::from(frame.mapped & 0x10 != 0);
    let toggle = out.hold == 0
        && frame.held_ns != u64::MAX
        && frame.held_ns > u64::from(hold_ms) * 1_000_000;
    out.mouse = frame.mouse ^ u8::from(toggle);
    if out.mouse != 0 {
        let delta = |v: i16| {
            if v.unsigned_abs() > dead_zone {
                v / divisor
            } else {
                0
            }
        };
        out.x = delta(frame.lx);
        out.y = -delta(frame.ly);
        out.left = u8::from(frame.mapped & 0x1000 != 0);
        out.right = u8::from(frame.mapped & 0x2000 != 0);
    }
    out
}

pub extern "C" fn shortcut(key: i32) -> u8 {
    // Ctrl+Alt+Shift is checked by the caller. Actions use the ASCII code
    // for their default SDL key, so custom bindings require no SDL dependency.
    u8::try_from(key).unwrap_or_default()
}

pub extern "C" fn button(button: u8, swap: u8) -> u8 {
    match (button, swap) {
        (1, 1) => 3,
        (3, 1) => 1,
        (1..=5, _) => button,
        _ => 0,
    }
}

pub extern "C" fn wheel(value: i32, reverse: u8) -> i8 {
    let value = value.clamp(-127, 127) as i8;
    if reverse != 0 { -value } else { value }
}

pub extern "C" fn motors(kind: u32, low: u16, high: u16, duration_ms: u16) -> Motors {
    Motors {
        low,
        high,
        duration_ms: if kind == 5 { duration_ms.min(250) } else { 0 },
    }
}
