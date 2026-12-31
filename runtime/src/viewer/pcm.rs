//! Session-local decoded media. An approved hook holds one reusable
//! lease until revocation or drop. Only the hook thread can publish plans or read samples.
//! The decoder never waits for a poll, device callback or user prompt.
use super::*;
use crate::local_audio::Format;
use std::sync::atomic::AtomicBool;

const SLOTS: usize = 4;
const WORDS: usize = 2048;

#[cfg(test)]
mod tests;

mod bulk;
mod dsp;
mod frames;
mod picture;

#[derive(Default)]
pub(super) struct Media {
    slots: std::sync::RwLock<[std::sync::Weak<Lease>; SLOTS]>,
    conflict: AtomicBool,
}

impl Media {
    // Keep ownership with the approved scope. Never wait for the registry
    // on the decoder or audio thread and never hold it across processing.
    fn snapshot(&self) -> [Option<Arc<Lease>>; SLOTS] {
        let Ok(slots) = self.slots.try_read() else {
            return Default::default();
        };
        std::array::from_fn(|i| slots[i].upgrade())
    }
}

pub(super) struct Lease {
    owner: String,
    current: Current,
    generation: u64,
    revoked: Arc<AtomicBool>,
    plan: AtomicU64,
    trim: AtomicU64,
    levels: Option<Box<dsp::Meter>>,
    equalizer: Option<Box<dsp::Equalizer>>,
    observer: Option<Box<Observer>>,
    picture: Option<Box<picture::Observer>>,
    frames: Option<Box<frames::Broker>>,
    monochrome: AtomicBool,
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

    fn withdraw(&self) {
        if let Some(frames) = &self.frames {
            frames.withdraw();
        }
        if let Some(picture) = &self.picture {
            picture.withdraw();
        }
    }
}

impl Scope {
    pub(super) fn grant_media(&mut self) -> bool {
        let samples = self.grants.contains(&Grant::AudioSamples);
        let picture = self.grants.contains(&Grant::VideoSamples);
        let frames = self.grants.iter().any(|grant| {
            matches!(
                grant,
                Grant::FrameRead | Grant::FrameWrite | Grant::FrameTransform | Grant::FrameGenerate
            )
        });
        let levels = self.grants.contains(&Grant::AudioLevels);
        let equalizer = self.grants.contains(&Grant::AudioEqualizer);
        if !self.grants.contains(&Grant::Monochrome)
            && !picture
            && !frames
            && !samples
            && !levels
            && !equalizer
            && !self.grants.contains(&Grant::AudioMix)
        {
            return true;
        }
        let Some(launcher) = &self.launcher else {
            return false;
        };
        if !launcher.active() || !(self.current)() || self.media_slot.is_some() {
            return false;
        }
        let lease = Arc::new(Lease {
            owner: self.id.clone(),
            current: self.current.clone(),
            generation: fields::generation(),
            revoked: launcher.revoked.clone(),
            plan: AtomicU64::new(0),
            trim: AtomicU64::new(0),
            levels: levels.then(Box::default),
            equalizer: equalizer.then(Box::default),
            observer: samples.then(|| Box::new(Observer::new())),
            picture: picture.then(Box::default),
            frames: frames.then(|| {
                Box::new(frames::Broker::new(
                    self.grants.contains(&Grant::FrameRead)
                        || self.grants.contains(&Grant::FrameTransform),
                ))
            }),
            monochrome: AtomicBool::new(false),
        });
        let Ok(mut slots) = self.viewer.media_hooks.slots.write() else {
            return false;
        };
        let Some(slot) = slots
            .iter_mut()
            .find(|slot| slot.upgrade().is_none_or(|old| !old.active()))
        else {
            drop(slots);
            crate::incident::warn(
                "viewer.media.capacity",
                "No available media leases",
                format!(
                    "{} requested a lease, all {SLOTS} slots are active",
                    self.id
                ),
                "Keeping the existing media leases",
            );
            return false;
        };
        *slot = Arc::downgrade(&lease);
        self.media_slot = Some(lease);
        true
    }

    fn media_lease(&self) -> Option<&Lease> {
        let lease = self.media_slot.as_deref()?;
        if !lease.active() {
            lease.withdraw();
            return None;
        }
        Some(lease)
    }

    pub(super) fn monochrome(&self, enabled: bool) -> Result<Vec<u8>> {
        if self.read != Some(true) || !self.grants.contains(&Grant::Monochrome) {
            return Err("monochrome not approved".into());
        }
        let lease = self.media_lease().ok_or("inactive picture control")?;
        lease.monochrome.store(enabled, Ordering::Release);
        Ok(br#"{"version":1,"accepted":true}"#.to_vec())
    }

    pub(super) fn pcm_snapshot(&self) -> Option<Samples> {
        let lease = self.media_lease()?;
        let samples = lease.observer.as_ref()?.take()?;
        lease.active().then_some(samples)
    }

    pub(super) fn levels_snapshot(&self) -> Option<dsp::Levels> {
        if self.read != Some(true) || !self.grants.contains(&Grant::AudioLevels) {
            return None;
        }
        let lease = self.media_lease()?;
        let levels = lease.levels.as_ref()?.take()?;
        lease.active().then_some(levels)
    }

    pub(super) fn equalizer(
        &self,
        bass: u8,
        mid: u8,
        treble: u8,
        crossfeed: u8,
    ) -> Result<Vec<u8>> {
        if self.read != Some(true) || !self.grants.contains(&Grant::AudioEqualizer) {
            return Err("no approved audio equalizer scope".into());
        }
        let lease = self.media_lease().ok_or("audio equalizer inactive")?;
        lease
            .equalizer
            .as_ref()
            .ok_or("audio equalizer inactive")?
            .set(bass, mid, treble, crossfeed);
        Ok(br#"{"version":1,"accepted":true}"#.to_vec())
    }

    pub(super) fn trim(&self, speaker_mask: u16, gains: &[u8]) -> Result<Vec<u8>> {
        if self.read != Some(true) || !self.grants.contains(&Grant::AudioMix) {
            return Err("no approved audio mix scope".into());
        }
        let lease = self.media_lease().ok_or("audio mix inactive")?;
        // The closed parser enforces one to eight gains in 2% steps. Pack the
        // exact layout and all coefficients together so a decoder cannot see
        // stale weights paired with a newly selected layout.
        let mut value = u64::from(speaker_mask);
        for (i, gain) in gains.iter().enumerate() {
            value |= u64::from(gain / 2) << (16 + 6 * i);
        }
        lease.trim.store(
            if gains.iter().all(|n| *n == 100) {
                0
            } else {
                value
            },
            Ordering::Release,
        );
        Ok(br#"{"version":1,"accepted":true}"#.to_vec())
    }

    pub(super) fn mix(&self, gain: u8, balance: i8, mono: bool, ceiling: u16) -> Result<Vec<u8>> {
        if self.read != Some(true) || !self.grants.contains(&Grant::AudioMix) {
            return Err("no approved audio mix scope".into());
        }
        let lease = self.media_lease().ok_or("audio mix inactive")?;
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
        let leases = self.media_hooks.snapshot();
        if leases.iter().all(Option::is_none) {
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
        for lease in leases.iter().flatten() {
            if !lease.active() {
                continue;
            }
            if let Some(observer) = &lease.observer {
                observer.publish(format, bytes);
            }
            if let Some(meter) = &lease.levels {
                meter.accumulate(format, bytes);
            }
            if let Some(eq) = &lease.equalizer
                && let Some(instruction) = eq.instruction(channels)
            {
                if !changed {
                    scratch.clear();
                    scratch.extend_from_slice(packet);
                    changed = true;
                }
                eq.process(instruction, format, &mut scratch[4..]);
            }
        }
        // All EQ/crossfeed runs before any gain, mute, ceiling or speaker
        // trim. A filter tail must not bring back an attenuated channel.
        for lease in leases.iter().flatten() {
            let plan = lease.plan.load(Ordering::Acquire);
            let trim = lease.trim.load(Ordering::Acquire);
            let matches_layout = trim != 0
                && u64::from(trim as u16) == format.speaker_mask
                && format.speaker_mask.count_ones() as usize == channels;
            if (plan == 0 && !matches_layout) || !lease.active() {
                continue;
            }
            if !changed {
                scratch.clear();
                scratch.extend_from_slice(packet);
                changed = true;
            }
            if plan != 0 {
                apply(&mut scratch[4..], channels, plan);
            }
            if matches_layout {
                for frame in scratch[4..].chunks_exact_mut(channels * 2) {
                    let mut gains = trim >> 16;
                    for sample in frame.as_chunks_mut::<2>().0 {
                        let value = i32::from(i16::from_le_bytes(*sample));
                        *sample = ((value * (gains & 63) as i32 / 50) as i16).to_le_bytes();
                        gains >>= 6;
                    }
                }
            }
        }
        if changed { scratch } else { packet }
    }
}
