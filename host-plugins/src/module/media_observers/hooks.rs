//! Provider-side work is a bounded copy into a preallocated slot. A busy
//! observer cannot cause the provider to allocate, perform I/O or wait.
use super::{Arc, Launch, Selector, Source, StreamInfo, delivery};
use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    time::{Duration, Instant},
};
use streaming_host_sdk::{
    audio::{AudioHooks, AudioPacket},
    encoder::{AccessUnit, Codec, EncoderFrame, EncoderHooks},
    lifecycle::{Cancellation, ProviderContext},
    session::{
        StreamHooks,
        media_copy::{Layout, Sample},
    },
};

/// Cumulative observations for one activation. No packet data, stream
/// identifiers or plugin-defined values are included.
#[derive(Clone, Copy, Debug, Default)]
pub struct Metrics {
    pub ready: bool,
    /// The delivery thread has given up its worker and all pending copies.
    /// A supervisor may still be finishing OS or database cleanup.
    pub retired: bool,
    pub offered: u64,
    pub copies: u64,
    pub bytes: u64,
    pub skipped: u64,
    pub stale: u64,
    pub delivered: u64,
    pub changed: u64,
    pub failed: bool,
    pub copy_ns: u64,
    pub delivery_ns: u64,
}

#[derive(Default)]
pub(super) struct Counts {
    pub ready: AtomicBool,
    pub retired: AtomicBool,
    offered: AtomicU64,
    copies: AtomicU64,
    bytes: AtomicU64,
    skipped: AtomicU64,
    pub stale: AtomicU64,
    pub delivered: AtomicU64,
    pub changed: AtomicU64,
    pub failed: AtomicBool,
    copy_ns: AtomicU64,
    pub delivery_ns: AtomicU64,
}

/// An approved, single-use registration. Launch only for the selected
/// provider and exact negotiated PLAY. Reopens require a fresh activation.
pub struct MediaObserver {
    selector: Selector,
    launch: Mutex<Option<Launch>>,
    counts: Arc<Counts>,
    source: Option<Policy>,
}

type Lookup = dyn Fn(&StreamInfo) -> Option<Arc<AtomicBool>> + Send + Sync;
type Eligible = dyn Fn() -> bool + Send + Sync;

struct Policy {
    lookup: Box<Lookup>,
    eligible: Arc<Eligible>,
}

pub(super) struct Lease {
    pub live: Arc<AtomicBool>,
    pub eligible: Arc<Eligible>,
}

impl MediaObserver {
    pub(super) fn new(selector: Selector, launch: Launch) -> Self {
        Self {
            selector,
            launch: Mutex::new(Some(launch)),
            counts: Arc::default(),
            source: None,
        }
    }

    /// Require a host-owned marker for this exact PLAY. Missing markers
    /// disable copies. Once live, the host must permanently close the marker
    /// on retirement or source changes. Recheck sensitive desktop eligibility
    /// off the provider thread immediately before each disclosure.
    #[must_use]
    pub fn with_source(
        mut self,
        lookup: impl Fn(&StreamInfo) -> Option<Arc<AtomicBool>> + Send + Sync + 'static,
        eligible: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Self {
        self.source = Some(Policy {
            lookup: Box::new(lookup),
            eligible: Arc::new(eligible),
        });
        self
    }

    pub fn metrics(&self) -> Metrics {
        let c = &self.counts;
        Metrics {
            ready: c.ready.load(Ordering::Acquire),
            retired: c.retired.load(Ordering::Acquire),
            failed: c.failed.load(Ordering::Acquire),
            offered: c.offered.load(Ordering::Relaxed),
            copies: c.copies.load(Ordering::Relaxed),
            bytes: c.bytes.load(Ordering::Relaxed),
            skipped: c.skipped.load(Ordering::Relaxed),
            stale: c.stale.load(Ordering::Relaxed),
            delivered: c.delivered.load(Ordering::Acquire),
            changed: c.changed.load(Ordering::Relaxed),
            copy_ns: c.copy_ns.load(Ordering::Relaxed),
            delivery_ns: c.delivery_ns.load(Ordering::Relaxed),
        }
    }

    fn start(&self, info: StreamInfo, ctx: &ProviderContext) -> Option<Producer> {
        if !self.selector.matches(&info) || ctx.cancellation().is_cancelled() {
            return None;
        }
        let source = self.selector.source;
        let policy = self.source.as_ref()?;
        let live = (policy.lookup)(&info)?;
        let lease = Lease {
            live: live.clone(),
            eligible: policy.eligible.clone(),
        };
        let launch = self.launch.try_lock().ok()?.take()?;
        let guards = [
            launch.member.user_gate(source.operation())?,
            launch.adapter.user_gate(source.operation())?,
        ];
        let (queue, pending) = mpsc::sync_channel(slots(source));
        let (release, available) = mpsc::sync_channel(slots(source));
        let producer = Producer {
            source,
            queue,
            available,
            guards,
            live,
            counts: self.counts.clone(),
            cancel: ctx.cancellation(),
            rate: Rate::default(),
            release: release.clone(),
        };
        let counts = self.counts.clone();
        let cancel = producer.cancel.clone();
        if std::thread::Builder::new()
            .name("media-copy".into())
            .spawn(move || {
                delivery::run(
                    launch,
                    source,
                    info,
                    cancel,
                    counts,
                    lease,
                    (pending, release),
                );
            })
            .is_err()
        {
            self.counts.failed.store(true, Ordering::Release);
            self.counts.retired.store(true, Ordering::Release);
            let _ = ctx.logger().log_warning(
                "Media observer unavailable",
                "The copy thread did not start",
                "Streaming continues without this observer",
            );
            return None;
        }
        Some(producer)
    }
}

pub(super) fn slots(source: Source) -> usize {
    match source {
        Source::RawVideo => 1,
        Source::CodedVideo => 2,
        Source::Opus => 4,
    }
}

pub(super) struct Job {
    pub at: Instant,
    pub sample: Sample,
    pub data: Vec<u8>,
}

#[derive(Default)]
struct Rate {
    start: Option<Instant>,
    samples: usize,
    bytes: usize,
}

impl Rate {
    fn allow(&mut self, source: Source, bytes: usize, now: Instant) -> bool {
        let (duration, samples, budget) = match source {
            Source::RawVideo => (Duration::from_millis(500), 1, Source::RawVideo.limit()),
            Source::CodedVideo => (Duration::from_secs(1), 240, 64 << 20),
            Source::Opus => (Duration::from_secs(1), 500, 4 << 20),
        };
        if self
            .start
            .is_none_or(|start| now.duration_since(start) >= duration)
        {
            self.start = Some(now);
            self.samples = 0;
            self.bytes = 0;
        }
        if self.samples >= samples || bytes > budget - self.bytes {
            return false;
        }
        self.samples += 1;
        self.bytes += bytes;
        true
    }
}

struct Producer {
    source: Source,
    queue: SyncSender<Job>,
    available: Receiver<Vec<u8>>,
    release: SyncSender<Vec<u8>>,
    guards: [crate::permissions::ActivationGate; 2],
    live: Arc<AtomicBool>,
    cancel: Cancellation,
    counts: Arc<Counts>,
    rate: Rate,
}

impl Producer {
    fn live(&self) -> bool {
        self.counts.ready.load(Ordering::Acquire)
            && self.live.load(Ordering::Acquire)
            && !self.cancel.is_cancelled()
            && self.guards.iter().all(|gate| gate.active())
    }

    fn offer(&mut self, size: usize, copy: impl FnOnce(&mut Vec<u8>) -> Option<Sample>) {
        self.counts.offered.fetch_add(1, Ordering::Relaxed);
        let at = Instant::now();
        if !self.live()
            || size == 0
            || size > self.source.limit()
            || !self.rate.allow(self.source, size, at)
        {
            self.counts.skipped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        // Slots cover both pending copies and the outstanding worker call.
        let Ok(mut data) = self.available.try_recv() else {
            self.counts.skipped.fetch_add(1, Ordering::Relaxed);
            return;
        };
        data.clear();
        let Some(sample) = copy(&mut data) else {
            self.counts.skipped.fetch_add(1, Ordering::Relaxed);
            let _ = self.release.try_send(data);
            return;
        };
        self.counts
            .copy_ns
            .fetch_add(at.elapsed().as_nanos() as u64, Ordering::Relaxed);
        self.counts
            .bytes
            .fetch_add(data.len() as u64, Ordering::Relaxed);
        self.counts.copies.fetch_add(1, Ordering::Relaxed);
        if !self.live() || self.queue.try_send(Job { at, sample, data }).is_err() {
            self.counts.stale.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn raw(&mut self, frame: &EncoderFrame, divisor: u8) {
        // Charge the full slot before validating and copying the active rows.
        self.offer(Source::RawVideo.limit(), |data| match frame {
            EncoderFrame::Cpu(cpu) => Sample::sample_cpu(cpu, data, divisor).ok(),
            _ => None,
        });
    }

    fn video(&mut self, codec: Codec, unit: &AccessUnit) {
        self.offer(unit.bytes.len(), |data| {
            if unit.pyrowave.is_some() != (codec == Codec::PyroWave)
                || unit
                    .pyrowave
                    .is_some_and(|meta| meta.critical_bytes > unit.bytes.len())
            {
                return None;
            }
            data.extend_from_slice(&unit.bytes);
            Some(Sample {
                sequence: unit.sequence,
                timestamp_ns: unit.timestamp_ns,
                layout: Layout::Video {
                    keyframe: unit.keyframe,
                    after_invalidation: unit.after_reference_invalidation,
                },
            })
        });
    }

    fn audio(&mut self, packet: &AudioPacket) {
        self.offer(packet.data.len(), |data| {
            data.extend_from_slice(&packet.data);
            Some(Sample {
                sequence: packet.sequence,
                timestamp_ns: 0,
                layout: Layout::Opus,
            })
        });
    }
}

impl StreamHooks for MediaObserver {
    fn encoder(&self, info: &StreamInfo, ctx: &ProviderContext, hooks: &mut EncoderHooks) {
        match self.selector.source {
            Source::RawVideo => {
                if let Some(mut producer) = self.start(*info, ctx) {
                    let divisor = self.selector.raw_divisor();
                    hooks.before(move |frame| producer.raw(frame, divisor));
                }
            }
            Source::CodedVideo => {
                if let Some(mut producer) = self.start(*info, ctx) {
                    let codec = info.codec;
                    hooks.after(move |result| {
                        if let Ok(Some(units)) = result {
                            for access in units {
                                producer.video(codec, access);
                            }
                        }
                    });
                }
            }
            Source::Opus => {}
        }
    }

    fn audio(&self, info: &StreamInfo, ctx: &ProviderContext, hooks: &mut AudioHooks) {
        if self.selector.source == Source::Opus
            && let Some(mut producer) = self.start(*info, ctx)
        {
            hooks.after(move |result| {
                if let Ok(Some(packet)) = result {
                    producer.audio(packet);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_budget_limits_both_samples_and_bytes_before_copying() {
        let now = Instant::now();
        for (source, interval, count, full) in [
            (Source::RawVideo, 500, 1, 1),
            (Source::CodedVideo, 1000, 240, 16),
            (Source::Opus, 1000, 500, 64),
        ] {
            let mut rate = Rate::default();
            let boundary = now + Duration::from_millis(interval);
            for _ in 0..count {
                assert!(rate.allow(source, 1, now));
            }
            assert!(!rate.allow(source, 1, boundary - Duration::from_nanos(1)));
            for _ in 0..full {
                assert!(rate.allow(source, source.limit(), boundary));
            }
            assert!(!rate.allow(source, 1, boundary));
        }
    }
}
