//! Bounded session-local audio metering and three-band playback processing.
use super::*;

const MAX_CHANNELS: usize = 8;

#[derive(Clone, Copy)]
pub(crate) struct Levels {
    pub sequence: u64,
    pub channels: u32,
    pub rate: u32,
    pub speaker_mask: u64,
    pub peak: [u16; MAX_CHANNELS],
    pub rms: [u16; MAX_CHANNELS],
}

impl serde::Serialize for Levels {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let channels = self.channels as usize;
        let mut state = serializer.serialize_struct("Levels", 6)?;
        state.serialize_field("sequence", &self.sequence)?;
        state.serialize_field("channels", &self.channels)?;
        state.serialize_field("rate", &self.rate)?;
        state.serialize_field("speaker_mask", &self.speaker_mask)?;
        state.serialize_field("peak", &self.peak[..channels])?;
        state.serialize_field("rms", &self.rms[..channels])?;
        state.end()
    }
}

#[derive(Default)]
pub(super) struct Meter {
    sequence: AtomicU64,
    latest: Mutex<Option<(Instant, Levels)>>,
}

impl Meter {
    pub fn accumulate(&self, format: Format, bytes: &[u8]) {
        let channels = format.channels as usize;
        if !(1..=MAX_CHANNELS).contains(&channels) || bytes.len() % (channels * 2) != 0 {
            return;
        }
        let frames = (bytes.len() / (channels * 2)).min(5760);
        if frames == 0 {
            return;
        }
        let mut peak = [0u16; MAX_CHANNELS];
        let mut square = [0u64; MAX_CHANNELS];
        for samples in bytes[..frames * channels * 2].chunks_exact(channels * 2) {
            for (channel, raw) in samples.chunks_exact(2).enumerate() {
                let value = i32::from(i16::from_le_bytes([raw[0], raw[1]]));
                let magnitude = value.unsigned_abs().min(32768) as u16;
                peak[channel] = peak[channel].max(magnitude);
                square[channel] += (value * value) as u64;
            }
        }
        let sequence = self
            .sequence
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        let mut rms = [0; MAX_CHANNELS];
        for channel in 0..channels {
            rms[channel] = (square[channel] / frames as u64).isqrt().min(32768) as u16;
        }
        let value = Levels {
            sequence,
            channels: format.channels,
            rate: format.rate,
            speaker_mask: format.speaker_mask,
            peak,
            rms,
        };
        if let Ok(mut latest) = self.latest.try_lock() {
            *latest = Some((Instant::now(), value));
        }
    }

    pub fn take(&self) -> Option<Levels> {
        let mut latest = self.latest.try_lock().ok()?;
        let (at, value) = latest.take()?;
        (at.elapsed() < FRESH).then_some(value)
    }
}

#[derive(Default)]
pub(super) struct Equalizer {
    plan: AtomicU64,
    state: Mutex<FilterState>,
}

#[derive(Default)]
struct FilterState {
    format: (u32, u32, u64),
    plan: u64,
    low: [f64; MAX_CHANNELS],
    low_mid: [f64; MAX_CHANNELS],
}

impl Equalizer {
    pub fn set(&self, bass: u8, mid: u8, treble: u8, crossfeed: u8) {
        let revision =
            ((self.plan.load(Ordering::Acquire) >> 28).wrapping_add(1) & 0x0fff_ffff) << 28;
        let plan = if (bass, mid, treble, crossfeed) == (100, 100, 100, 0) {
            revision
        } else {
            revision
                | u64::from(bass)
                | (u64::from(mid) << 7)
                | (u64::from(treble) << 14)
                | (u64::from(crossfeed) << 21)
                | (1 << 27)
        };
        self.plan.store(plan, Ordering::Release);
    }

    pub fn instruction(&self, channels: usize) -> Option<u64> {
        if !(1..=MAX_CHANNELS).contains(&channels) {
            return None;
        }
        let plan = self.plan.load(Ordering::Acquire);
        (plan & (1 << 27) != 0).then_some(plan)
    }

    pub fn process(&self, plan: u64, format: Format, pcm: &mut [u8]) {
        let channels = format.channels as usize;
        let Ok(mut state) = self.state.try_lock() else {
            return;
        };
        if state.format != (format.rate, format.channels, format.speaker_mask) {
            *state = FilterState {
                format: (format.rate, format.channels, format.speaker_mask),
                ..Default::default()
            };
        }
        if state.plan != plan {
            *state = FilterState {
                format: (format.rate, format.channels, format.speaker_mask),
                plan,
                ..Default::default()
            };
        }
        let bass = (plan & 127) as f64 / 100.0;
        let mid = ((plan >> 7) & 127) as f64 / 100.0;
        let treble = ((plan >> 14) & 127) as f64 / 100.0;
        let cross = (((plan >> 21) & 63) as f64 / 100.0).min(0.5);
        let low_a = 1.0 - (-std::f64::consts::TAU * 250.0 / f64::from(format.rate)).exp();
        let mid_a = 1.0 - (-std::f64::consts::TAU * 2500.0 / f64::from(format.rate)).exp();
        for frame in pcm.chunks_exact_mut(channels * 2) {
            let mut input = [0i32; MAX_CHANNELS];
            let mut pre_cross = [0.0f64; MAX_CHANNELS];
            for (channel, sample) in frame.chunks_exact(2).enumerate() {
                input[channel] = i32::from(i16::from_le_bytes([sample[0], sample[1]]));
            }
            for channel in 0..channels {
                let x = f64::from(input[channel]);
                state.low[channel] += low_a * (x - state.low[channel]);
                state.low_mid[channel] += mid_a * (x - state.low_mid[channel]);
                let low = state.low[channel];
                let middle = state.low_mid[channel] - low;
                let high = x - state.low_mid[channel];
                pre_cross[channel] = low * bass + middle * mid + high * treble;
            }
            for channel in 0..channels {
                let out = if channels == 2 && cross > 0.0 {
                    let other = 1 - channel;
                    pre_cross[channel] * (1.0 - cross) + pre_cross[other] * cross
                } else {
                    pre_cross[channel]
                };
                // Stateful filters and crossfeed must not restore energy that an
                // earlier viewer already removed from this channel.
                let ceiling = f64::from(input[channel].unsigned_abs());
                let out = out.clamp(-ceiling, ceiling);
                let sample = (out.round() as i32).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
                frame[channel * 2..channel * 2 + 2].copy_from_slice(&sample.to_le_bytes());
            }
        }
    }
}
