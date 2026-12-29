//! A signed worker can attenuate either channel of the current stereo
//! stream. Capture routing and the samples themselves stay in the host.

/// Per-channel amplitude in percent of the captured signal. This is
/// an optional effect, unsuitable for privacy filtering or enforcing mute.
/// Withdrawal restores the original levels for future PCM blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(try_from = "Levels")
)]
pub struct AudioPlan {
    left_percent: u8,
    right_percent: u8,
    #[cfg_attr(feature = "json", serde(skip_serializing_if = "Option::is_none"))]
    compression: Option<[u16; 2]>,
}

impl AudioPlan {
    pub const IDENTITY: Self = Self {
        left_percent: 100,
        right_percent: 100,
        compression: None,
    };

    /// Amplitude can only be reduced. No clipping, channel exchange or gain
    /// above the negotiated desktop mix is permitted.
    pub const fn new(left_percent: u8, right_percent: u8) -> Option<Self> {
        if left_percent > 100 || right_percent > 100 {
            return None;
        }
        Some(Self {
            left_percent,
            right_percent,
            compression: None,
        })
    }

    /// Apply a symmetric, memoryless compressor after channel gain. The
    /// threshold is a magnitude in signed PCM16 units. Above this threshold,
    /// retain only the requested percent of the excess. Zero is a hard limit.
    pub fn with_compression(mut self, threshold: u16, retain: u16) -> Option<Self> {
        if threshold > 32767 || retain > 100 {
            return None;
        }
        self.compression = Some([threshold, retain]);
        Some(self)
    }

    /// Combine live contributors conservatively. Take the lower channel
    /// gains, earlier threshold and smaller slope, never cumulative gain.
    pub fn intersect(self, other: Self) -> Self {
        let compression = match (self.compression, other.compression) {
            (Some([a, b]), Some([c, d])) => Some([a.min(c), b.min(d)]),
            (a, b) => a.or(b),
        };
        Self {
            left_percent: self.left_percent.min(other.left_percent),
            right_percent: self.right_percent.min(other.right_percent),
            compression,
        }
    }

    /// Evaluate both channels in place, without IPC, playback history or allocation.
    pub fn apply(self, pcm: &mut [[i16; 2]]) {
        let gains = self.percentages().map(i32::from);
        for frame in pcm {
            for (sample, gain) in frame.iter_mut().zip(gains) {
                let mut v = i32::from(*sample) * gain / 100;
                if let Some([threshold, retain]) = self.compression {
                    let excess = (v.abs() - i32::from(threshold)).max(0);
                    v = v.signum() * (v.abs() - excess + excess * i32::from(retain) / 100);
                }
                *sample = v as i16;
            }
        }
    }

    /// Left, then right, in the same order as the Opus input.
    pub const fn percentages(self) -> [u8; 2] {
        [self.left_percent, self.right_percent]
    }
}

#[cfg(feature = "json")]
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Levels {
    left_percent: u8,
    right_percent: u8,
    compression: Option<[u16; 2]>,
}

#[cfg(feature = "json")]
impl TryFrom<Levels> for AudioPlan {
    type Error = &'static str;

    fn try_from(levels: Levels) -> Result<Self, Self::Error> {
        let plan = Self::new(levels.left_percent, levels.right_percent)
            .ok_or("Audio amplitude must be between 0 and 100 percent")?;
        match levels.compression {
            Some([threshold, retain]) => plan
                .with_compression(threshold, retain)
                .ok_or("Invalid PCM threshold or compression percentage"),
            None => Ok(plan),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_plan_only_reduces_stereo_levels() {
        assert_eq!(AudioPlan::new(100, 100), Some(AudioPlan::IDENTITY));
        assert_eq!(AudioPlan::new(0, 75).unwrap().percentages(), [0, 75]);
        assert_eq!(AudioPlan::new(101, 0), None);
        assert_eq!(AudioPlan::new(0, 255), None);
    }

    #[test]
    fn sample_curve_is_bounded_and_symmetric_for_the_full_pcm_range() {
        let left = AudioPlan::new(80, 100)
            .unwrap()
            .with_compression(4000, 60)
            .unwrap();
        let right = AudioPlan::new(100, 75)
            .unwrap()
            .with_compression(6000, 25)
            .unwrap();
        let merged = left.intersect(right);
        assert_eq!(merged, right.intersect(left));
        assert_eq!(
            merged,
            AudioPlan::new(80, 75)
                .unwrap()
                .with_compression(4000, 25)
                .unwrap()
        );
        let mut pcm: Vec<_> = (i16::MIN..=i16::MAX).map(|v| [v, v]).collect();
        merged.apply(&mut pcm);
        for (v, [l, r]) in (i16::MIN..=i16::MAX).zip(pcm) {
            for (actual, gain) in [(l, 80), (r, 75)] {
                let v = i32::from(v) * gain / 100;
                assert_eq!(
                    i32::from(actual),
                    v.signum() * (v.abs().min(4000) + (v.abs() - 4000).max(0) / 4)
                );
            }
        }
    }

    #[cfg(feature = "json")]
    #[test]
    fn a_worker_cannot_request_gain_or_choose_the_monitor() {
        let plan = AudioPlan::new(50, 100).unwrap();
        let json = serde_json::to_string(&plan).unwrap();
        assert_eq!(serde_json::from_str::<AudioPlan>(&json).unwrap(), plan);
        let curve = plan.with_compression(12000, 25).unwrap();
        assert_eq!(
            serde_json::from_value::<AudioPlan>(serde_json::to_value(curve).unwrap()).unwrap(),
            curve
        );
        for invalid in [
            r#"{"left_percent":50,"right_percent":100,"compression":[32768,50]}"#,
            r#"{"left_percent":50,"right_percent":100,"compression":[0,101]}"#,
            r#"{"left_percent":101,"right_percent":50}"#,
            r#"{"left_percent":20,"right_percent":-1}"#,
            r#"{"left_percent":70}"#,
            r#"{"left_percent":0,"right_percent":0,"sink":"other"}"#,
        ] {
            assert!(serde_json::from_str::<AudioPlan>(invalid).is_err());
        }
    }
}
