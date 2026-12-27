//! A distributor may tune reactions to measured load, never select or identify
//! a player, change their budget, enable borrowing, or exceed the stream cap.
use streaming_updates::Result;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PacingPolicy {
    pub overload_samples: u8,
    pub contention_samples: u8,
    pub recovery_samples: u8,
    pub overload_floor: f64,
    pub contention_floor: f64,
    pub recovery_multiplier: f64,
}

impl PacingPolicy {
    pub const BUNDLED: Self = Self {
        overload_samples: 2,
        contention_samples: 3,
        recovery_samples: 3,
        overload_floor: 0.65,
        contention_floor: 0.85,
        recovery_multiplier: 1.025,
    };

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let &[
            overload @ 1..=4,
            contention @ 2..=8,
            recovery @ 2..=8,
            floor @ 60..=90,
            rescue @ 80..=95,
            growth @ 5..=50,
        ] = bytes
        else {
            return Err("invalid seat pacing policy".into());
        };
        Ok(Self {
            overload_samples: overload,
            contention_samples: contention,
            recovery_samples: recovery,
            overload_floor: f64::from(floor) / 100.,
            contention_floor: f64::from(rescue) / 100.,
            recovery_multiplier: 1. + f64::from(growth) / 1000.,
        })
    }
}
