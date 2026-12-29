//! Session-local decoded audio. An approved hook owns one slot until the
//! viewer closes. Only the hook thread can publish plans or read samples.
//! The decoder never waits for a poll, device callback or user prompt.
use super::*;
use crate::local_audio::Format;
use std::sync::atomic::AtomicBool;

const SLOTS: usize = 4;
const WORDS: usize = 2048;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Audio {
    slots: [OnceLock<Lease>; SLOTS],
}

struct Lease {
    current: Current,
    generation: u64,
    revoked: Arc<AtomicBool>,
    plan: AtomicU64,
    observer: Option<Box<Observer>>,
}

struct Observer {
    sequence: AtomicU64,
    latest: Mutex<Block>,
}

struct Block {
    sequence: u64,
    at: Instant,
    format: Format,
    samples: [i16; WORDS],
    len: usize,
}

#[derive(serde::Serialize)]
pub(super) struct Samples {
    sequence: u64,
    channels: u32,
    rate: u32,
    speaker_mask: u64,
    pcm: Vec<i16>,
}

impl Observer {
    fn new() -> Self {
        Self {
            sequence: AtomicU64::new(0),
            latest: Mutex::new(Block {
                sequence: 0,
                at: Instant::now(),
                format: Format::default(),
                samples: [0; WORDS],
                len: 0,
            }),
        }
    }

    fn publish(&self, format: Format, bytes: &[u8]) {
        let sequence = self
            .sequence
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        let Ok(mut block) = self.latest.try_lock() else {
            return;
        };
        let channels = format.channels as usize;
        let frames = (bytes.len() / 2 / channels).min(256).min(WORDS / channels);
        let len = frames * channels;
        for (sample, bytes) in block.samples[..len]
            .iter_mut()
            .zip(bytes.as_chunks::<2>().0)
        {
            *sample = i16::from_le_bytes(*bytes);
        }
        block.len = len;
        block.sequence = sequence;
        block.format = format;
        block.at = Instant::now();
    }

    fn take(&self) -> Option<Samples> {
        let mut block = self.latest.lock().ok()?;
        let len = std::mem::take(&mut block.len);
        if len == 0 || block.at.elapsed() >= FRESH {
            return None;
        }
        Some(Samples {
            sequence: block.sequence,
            channels: block.format.channels,
            rate: block.format.rate,
            speaker_mask: block.format.speaker_mask,
            pcm: block.samples[..len].to_vec(),
        })
    }
}

impl Lease {
    fn active(&self) -> bool {
        !self.revoked.load(Ordering::Acquire)
            && fields::generation() == self.generation
            && (self.current)()
    }
}

impl Scope {
    pub(super) fn grant_pcm(&mut self) -> bool {
        let samples = self.grants.contains(&Grant::AudioSamples);
        if !samples && !self.grants.contains(&Grant::AudioMix) {
            return true;
        }
        let Some(launcher) = &self.launcher else {
            return false;
        };
        if !launcher.active() || !(self.current)() || self.pcm_slot.is_some() {
            return false;
        }
        let mut lease = Lease {
            current: self.current.clone(),
            generation: fields::generation(),
            revoked: launcher.revoked.clone(),
            plan: AtomicU64::new(0),
            observer: samples.then(|| Box::new(Observer::new())),
        };
        for (index, slot) in self.viewer.audio_hooks.slots.iter().enumerate() {
            match slot.set(lease) {
                Ok(()) => {
                    self.pcm_slot = Some(index);
                    return true;
                }
                Err(value) => lease = value,
            }
        }
        false
    }

    fn pcm_lease(&self) -> Option<&Lease> {
        self.viewer.audio_hooks.slots[self.pcm_slot?]
            .get()
            .filter(|v| v.active())
    }

    pub(super) fn pcm_snapshot(&self) -> Option<Samples> {
        let lease = self.pcm_lease()?;
        let samples = lease.observer.as_ref()?.take()?;
        lease.active().then_some(samples)
    }

    pub(super) fn mix(&self, gain: u8, balance: i8, mono: bool, ceiling: u16) -> Result<Vec<u8>> {
        if self.read != Some(true) || !self.grants.contains(&Grant::AudioMix) {
            return Err("no approved audio mix scope".into());
        }
        let lease = self.pcm_lease().ok_or("audio mix inactive")?;
        // The closed proposal parser bounds every scalar. One release store
        // publishes the whole instruction, including an explicit reset.
        let word = if (gain, balance, mono, ceiling) == (100, 0, false, 32768) {
            0
        } else {
            let [lo, hi] = ceiling.to_le_bytes();
            u64::from_le_bytes([gain, balance as u8, u8::from(mono), lo, hi, 0, 0, 1])
        };
        lease.plan.store(word, Ordering::Release);
        Ok(br#"{"version":1,"accepted":true}"#.to_vec())
    }
}

fn apply(pcm: &mut [u8], channels: usize, plan: u64) {
    let [gain, balance, mono, lo, hi, ..] = plan.to_le_bytes();
    let balance = i32::from(balance as i8);
    let limit = i32::from(u16::from_le_bytes([lo, hi]));
    let scale = |value: i32, weight: i32| {
        // |sample| <= 32768, gain * weight <= 10000. Truncate toward zero.
        let out = value * i32::from(gain) * weight / 10_000;
        (out.clamp(-limit, limit.min(32767)) as i16).to_le_bytes()
    };
    if channels == 2 && (mono != 0 || balance != 0) {
        for frame in pcm.as_chunks_mut::<4>().0 {
            let mut left = i32::from(i16::from_le_bytes([frame[0], frame[1]]));
            let mut right = i32::from(i16::from_le_bytes([frame[2], frame[3]]));
            if mono != 0 {
                left = (left + right) / 2;
                right = left;
            }
            frame[..2].copy_from_slice(&scale(left, 100 - balance.max(0)));
            frame[2..].copy_from_slice(&scale(right, 100 + balance.min(0)));
        }
    } else {
        for sample in pcm.as_chunks_mut::<2>().0 {
            *sample = scale(i16::from_le_bytes(*sample).into(), 100);
        }
    }
}

impl Viewer {
    /// Decoder replies carry an i32 frame count and interleaved S16LE.
    /// Borrow them unchanged unless at least one live plan transforms audio.
    pub(crate) fn pcm<'a>(
        &self,
        format: Format,
        packet: &'a [u8],
        scratch: &'a mut Vec<u8>,
    ) -> &'a [u8] {
        if self.audio_hooks.slots[0].get().is_none() {
            return packet;
        }
        let Some((header, bytes)) = packet.split_first_chunk::<4>() else {
            return packet;
        };
        let channels = format.channels as usize;
        let frames = i32::from_le_bytes(*header);
        if !(1..=255).contains(&channels)
            || !(8_000..=48_000).contains(&format.rate)
            || !(1..=5760).contains(&frames)
            || bytes.len() != frames as usize * channels * 2
        {
            return packet;
        }
        let mut changed = false;
        for slot in &self.audio_hooks.slots {
            let Some(lease) = slot.get() else { break };
            if !lease.active() {
                continue;
            }
            if let Some(observer) = &lease.observer {
                observer.publish(format, bytes);
            }
            let plan = lease.plan.load(Ordering::Acquire);
            if plan == 0 {
                continue;
            }
            if !changed {
                scratch.clear();
                scratch.extend_from_slice(packet);
                changed = true;
            }
            apply(&mut scratch[4..], channels, plan);
        }
        if changed { scratch } else { packet }
    }
}
