//! One authenticated PLAY may survive one local console transition. The
//! supervisor is the only writer on the inherited lifetime pipe. A new
//! listener (and fresh authorization) is required for all subsequent PLAYs.
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Idle,
    Playing,
    Waiting,
    Approved([u8; 32]),
    Closed,
}

pub struct ConsoleHandoff {
    phase: Mutex<Phase>,
    stop: Box<dyn Fn() + Send + Sync>,
}

impl ConsoleHandoff {
    pub fn new(stop: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            phase: Mutex::new(Phase::Idle),
            stop: Box::new(stop),
        }
    }

    pub(crate) fn phase(&self) -> Phase {
        *self.phase.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn admitting(&self) -> bool {
        self.phase() == Phase::Idle
    }

    // Start only after both authenticated control and a video probe.
    pub(crate) fn begin(&self) -> Option<Playback<'_>> {
        let mut phase = self.phase.lock().ok()?;
        if *phase != Phase::Idle {
            return None;
        }
        *phase = Phase::Playing;
        Some(Playback(self))
    }

    pub fn suspend(&self) -> bool {
        let mut phase = self.phase.lock().unwrap_or_else(|e| e.into_inner());
        match *phase {
            Phase::Playing | Phase::Waiting => {
                *phase = Phase::Waiting;
                true
            }
            _ => {
                *phase = Phase::Closed;
                (self.stop)();
                false
            }
        }
    }

    pub fn approve(&self, generation: [u8; 32]) -> bool {
        let mut phase = self.phase.lock().unwrap_or_else(|e| e.into_inner());
        if *phase != Phase::Waiting || !generation.iter().all(u8::is_ascii_hexdigit) {
            *phase = Phase::Closed;
            (self.stop)();
            return false;
        }
        *phase = Phase::Approved(generation);
        true
    }
}

pub(crate) struct Playback<'a>(&'a ConsoleHandoff);

impl Drop for Playback<'_> {
    fn drop(&mut self) {
        let mut phase = self.0.phase.lock().unwrap_or_else(|e| e.into_inner());
        if *phase == Phase::Playing {
            *phase = Phase::Idle;
        } else {
            *phase = Phase::Closed;
            (self.0.stop)();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn a_single_confirmed_stream_crosses_once_then_retires() {
        let closed = std::sync::Arc::new(AtomicBool::new(false));
        let signal = closed.clone();
        let handoff = ConsoleHandoff::new(move || signal.store(true, Ordering::Release));
        drop(handoff.begin().unwrap());
        assert!(handoff.admitting());
        let play = handoff.begin().unwrap();
        assert!(handoff.begin().is_none());
        assert!(handoff.suspend());
        assert!(!handoff.admitting());
        assert!(handoff.suspend()); // desktop switch and supervisor can race
        assert!(handoff.approve([b'a'; 32]));
        assert!(!closed.load(Ordering::Acquire));
        assert!(handoff.begin().is_none());
        drop(play);
        assert!(closed.load(Ordering::Acquire));
        assert!(!handoff.admitting());
    }

    #[test]
    fn idle_wrong_order_replacement_and_disconnect_during_gap_fail_closed() {
        for case in 0..5 {
            let h = ConsoleHandoff::new(|| {});
            if case == 0 {
                assert!(!h.suspend());
            } else {
                let _play = h.begin().unwrap();
                if case == 1 {
                    assert!(!h.approve([b'a'; 32]));
                } else {
                    assert!(h.suspend());
                    if case == 2 {
                        assert!(!h.approve([b'/'; 32]));
                    } else if case == 3 {
                        assert!(h.approve([b'a'; 32]));
                        assert!(!h.approve([b'b'; 32]));
                    }
                }
            }
            assert_eq!(h.phase(), Phase::Closed);
        }
    }
}
