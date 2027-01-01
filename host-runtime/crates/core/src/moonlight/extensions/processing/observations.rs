//! One bounded queue per media type per PLAY. Capture and encoder threads only offer metadata.
//! Dispatch, serialization, permission checks and diagnostics run off-thread.
use super::super::graph::SessionPlugins;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError},
    },
    time::{Duration, Instant},
};
use streaming_host_module_state::interfaces::{Grant, PlanLease, SessionInterfaces};
use streaming_host_sdk::{
    encoder::EncoderHooks,
    interfaces::InterfaceError,
    logging::Logger,
    outcome::Decision,
    participation::Encoded,
    session::{
        CaptureFrame, StreamInfo,
        processing::{
            CAPTURE_OBSERVE, CaptureObservation, CaptureStatus, ENCODER_OBSERVE,
            EncoderObservation, GAMEPAD_OBSERVE, GamepadControl, GamepadObservation,
            HAPTICS_OBSERVE, HapticEffect, HapticsObservation, PCM_OBSERVE, PcmObservation,
        },
    },
    stream::CaptureHooks,
};
use streaming_security::session::Subject;

mod filter;
mod samples;
pub(super) use filter::PcmFilter;
use samples::Source;

const CAPACITY: usize = 8;
const MAX_AGE: Duration = Duration::from_millis(75);
const REPORTS_PER_SECOND: usize = 120;

#[derive(Default)]
pub(in crate::moonlight::extensions) struct Observers {
    pending: Vec<Destination>,
    sender: Option<Sender>,
}

struct Destination {
    graph: Arc<SessionInterfaces>,
    grants: Vec<Grant>,
    leases: Vec<PlanLease>,
    retry: Option<Instant>,
}

impl Destination {
    fn for_play(
        method: &'static str,
        graph: &Arc<SessionInterfaces>,
        grants: &[Grant],
        stream: &StreamInfo,
        subject: &Subject,
    ) -> Option<Self> {
        let leases: Vec<_> = grants
            .iter()
            .filter_map(|g| {
                graph.plan_lease_for_play(
                    method,
                    &g.interface,
                    g.major,
                    &g.operation,
                    stream,
                    subject,
                )
            })
            .collect();
        (!leases.is_empty()).then(|| Self {
            graph: graph.clone(),
            grants: grants.to_vec(),
            leases,
            retry: None,
        })
    }
}

#[derive(Clone, Copy)]
enum Record {
    Capture {
        attempt: u64,
        status: CaptureStatus,
    },
    Encoded(Encoded),
    Pcm {
        first_frame: u64,
        count: usize,
        samples: [[i16; 2]; PcmObservation::MAX_FRAMES],
    },
    Rumble {
        sequence: u64,
        slot: u8,
        low: u16,
        high: u16,
    },
    Haptics {
        sequence: u64,
        slot: u8,
        first_frame: u16,
        samples: [[i16; 2]; PcmObservation::MAX_FRAMES],
    },
    Pad {
        sequence: u64,
        slot: u8,
        control: GamepadControl,
    },
}

#[derive(Clone)]
struct Sender {
    queue: SyncSender<(Instant, Record)>,
    missed: Arc<AtomicBool>,
    live: Availability,
}

#[derive(Clone)]
struct Availability {
    play: Arc<AtomicBool>,
    source: Option<Arc<Source>>,
    #[cfg(any(windows, test))]
    desktop: Arc<std::sync::OnceLock<Arc<AtomicBool>>>,
}

impl Availability {
    // The broker rechecks this flag after waiting for a provider slot.
    // Watch retires a bound source before closing the wider PLAY gate.
    fn delivery(&self) -> &AtomicBool {
        #[cfg(any(windows, test))]
        if let Some(source) = self.desktop.get() {
            return source;
        }
        &self.play
    }

    fn active(&self) -> bool {
        #[cfg(any(windows, test))]
        if self
            .desktop
            .get()
            .is_some_and(|source| !source.load(Ordering::Acquire))
        {
            return false;
        }
        self.play.load(Ordering::Acquire)
    }

    // Only the dispatch thread calls OS functions. Once retired, a report
    // queue never switches to a replacement source or a different desktop.
    fn ready(&self) -> bool {
        #[cfg(windows)]
        if let Some(source) = self.desktop.get()
            && !crate::eligible_media_desktop()
        {
            source.store(false, Ordering::Release);
        }
        self.active()
    }

    #[cfg(any(windows, test))]
    fn bind(&self, source: Arc<AtomicBool>) {
        if let Err(replacement) = self.desktop.set(source) {
            replacement.store(false, Ordering::Release);
            if let Some(old) = self.desktop.get() {
                old.store(false, Ordering::Release);
            }
        }
    }
}

impl Observers {
    #[cfg(windows)]
    pub(in crate::moonlight::extensions) fn enabled(&self) -> bool {
        self.sender.is_some()
    }

    #[cfg(windows)]
    pub(in crate::moonlight::extensions) fn bind_desktop(&self, source: &Arc<AtomicBool>) {
        if let Some(sender) = &self.sender {
            if !streaming_host_module_state::media_observers::eligible_user_session()
                .unwrap_or(false)
            {
                source.store(false, Ordering::Release);
            }
            sender.live.bind(source.clone());
        }
    }

    pub(super) fn register(
        &mut self,
        method: &'static str,
        graph: &Arc<SessionInterfaces>,
        grants: &[Grant],
        stream: &StreamInfo,
        subject: &Subject,
    ) {
        self.pending.extend(Destination::for_play(
            method, graph, grants, stream, subject,
        ));
    }

    pub(in crate::moonlight::extensions) fn start(
        &mut self,
        stream: StreamInfo,
        subject: &Subject,
        live: Arc<AtomicBool>,
    ) {
        self.start_with(stream, subject, live, None);
    }

    fn start_with(
        &mut self,
        stream: StreamInfo,
        subject: &Subject,
        live: Arc<AtomicBool>,
        source: Option<Arc<Source>>,
    ) {
        if self.pending.is_empty() {
            return;
        }
        let destinations = std::mem::take(&mut self.pending);
        let subject = subject.clone();
        let (queue, receive) = mpsc::sync_channel(CAPACITY);
        let missed = Arc::new(AtomicBool::default());
        let live = Availability {
            play: live,
            source,
            #[cfg(any(windows, test))]
            desktop: Arc::default(),
        };
        let sender = Sender {
            queue,
            live: live.clone(),
            missed: missed.clone(),
        };
        let logger = streaming_host_module_state::diagnostic_logger(crate::log_owner::SESSION);
        let worker_log = logger.clone();
        match std::thread::Builder::new()
            .name("session-media-reports".into())
            .spawn(move || {
                dispatch(
                    destinations,
                    receive,
                    stream,
                    subject,
                    live,
                    missed,
                    worker_log,
                );
            }) {
            Ok(_) => self.sender = Some(sender),
            Err(_) => {
                let _ = logger.log_warning(
                    "Media reporting unavailable",
                    "The host could not start the reporting thread",
                    "The stream continues without these media reports",
                );
            }
        }
    }

    pub(in crate::moonlight::extensions) fn attach_capture(
        &self,
        hooks: &mut CaptureHooks<CaptureFrame>,
    ) {
        let Some(sender) = self.sender.clone() else {
            return;
        };
        let mut attempt = 0u64;
        hooks.after(move |result| {
            if !sender.live.active() {
                return;
            }
            attempt = attempt.saturating_add(1);
            let status = match result {
                Ok(Some(frame)) => {
                    #[cfg(target_os = "linux")]
                    let (width, height, sequence, timestamp_ns) = (
                        frame.width,
                        frame.height,
                        frame.sequence,
                        frame.timestamp_ns,
                    );
                    #[cfg(windows)]
                    let (width, height) = frame.dimensions();
                    #[cfg(windows)]
                    let (sequence, timestamp_ns) = (frame.sequence(), frame.timestamp_ns());
                    CaptureStatus::Frame {
                        width,
                        height,
                        sequence,
                        timestamp_ns,
                    }
                }
                Ok(None) => CaptureStatus::Idle,
                Err(_) => CaptureStatus::Failed,
            };
            if let Err(TrySendError::Full(_)) = sender
                .queue
                .try_send((Instant::now(), Record::Capture { attempt, status }))
            {
                sender.missed.store(true, Ordering::Release);
            }
        });
    }

    pub(in crate::moonlight::extensions) fn attach(&self, hooks: &mut EncoderHooks) {
        let Some(sender) = self.sender.clone() else {
            return;
        };
        hooks.after(move |result| {
            if let Ok(Some(units)) = result {
                for unit in units {
                    if !sender.live.active() {
                        return;
                    }
                    let metadata = Encoded {
                        sequence: unit.sequence,
                        timestamp_ns: unit.timestamp_ns,
                        bytes: unit.bytes.len(),
                        keyframe: unit.keyframe,
                    };
                    match sender
                        .queue
                        .try_send((Instant::now(), Record::Encoded(metadata)))
                    {
                        Ok(()) => {}
                        Err(TrySendError::Full(_)) => {
                            sender.missed.store(true, Ordering::Release);
                            return;
                        }
                        Err(TrySendError::Disconnected(_)) => return,
                    }
                }
            }
        });
    }
}

fn dispatch(
    mut destinations: Vec<Destination>,
    receive: Receiver<(Instant, Record)>,
    stream: StreamInfo,
    subject: Subject,
    live: Availability,
    missed: Arc<AtomicBool>,
    logger: Logger,
) {
    let mut window = Instant::now();
    let limit = if live.source.is_some() {
        640
    } else {
        REPORTS_PER_SECOND
    };
    let mut remaining = limit;
    while live.active() {
        let next = receive.recv_timeout(MAX_AGE);
        destinations.retain(|entry| entry.leases.iter().any(PlanLease::active));
        if destinations.is_empty() || !live.active() {
            break;
        }
        if window.elapsed() >= Duration::from_secs(1) {
            if missed.swap(false, Ordering::AcqRel) {
                let _ = logger.log_warning(
                    "Media reports skipped",
                    "The reporting queue, rate or age limit was reached",
                    "The stream continues. Observations may have gaps.",
                );
            }
            window = Instant::now();
            remaining = limit;
        }
        let (at, unit) = match next {
            Ok(item) => item,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let deadline = at + MAX_AGE;
        if remaining == 0 || Instant::now() >= deadline {
            missed.store(true, Ordering::Release);
            continue;
        }
        remaining -= 1;
        let name = match unit {
            Record::Capture { .. } => CAPTURE_OBSERVE.name(),
            Record::Encoded(_) => ENCODER_OBSERVE.name(),
            Record::Pcm { .. } => PCM_OBSERVE.name(),
            Record::Pad { .. } => GAMEPAD_OBSERVE.name(),
            Record::Rumble { .. } | Record::Haptics { .. } => HAPTICS_OBSERVE.name(),
        };
        for destination in &mut destinations {
            if Instant::now() >= deadline || !live.ready() {
                missed.store(true, Ordering::Release);
                break;
            }
            if destination
                .retry
                .is_some_and(|until| Instant::now() < until)
            {
                continue;
            }
            if let Record::Pad { slot, .. }
            | Record::Rumble { slot, .. }
            | Record::Haptics { slot, .. } = unit
                && !destination
                    .leases
                    .iter()
                    .any(|l| l.active() && l.slots() & (1 << slot) != 0)
            {
                continue;
            }
            let authorized = || live.source.is_none() || live.can_offer();
            let replies = destination
                .graph
                .builtin_for_observation(
                    &destination.grants,
                    &stream,
                    &subject,
                    live.delivery(),
                    &authorized,
                    deadline,
                )
                .map_err(|_| InterfaceError::Unavailable)
                .and_then(|host| match unit {
                    Record::Capture { attempt, status } => CAPTURE_OBSERVE.broadcast(
                        &host,
                        &CaptureObservation {
                            stream,
                            attempt,
                            status,
                        },
                    ),
                    Record::Pcm {
                        first_frame,
                        count,
                        samples,
                    } => PCM_OBSERVE.broadcast(
                        &host,
                        &PcmObservation {
                            stream,
                            first_frame,
                            samples: samples[..count].to_vec(),
                        },
                    ),
                    Record::Pad {
                        sequence,
                        slot,
                        control,
                    } => GAMEPAD_OBSERVE.broadcast(
                        &host,
                        &GamepadObservation {
                            stream,
                            sequence,
                            slot,
                            control,
                        },
                    ),
                    Record::Rumble {
                        sequence,
                        slot,
                        low,
                        high,
                    } => HAPTICS_OBSERVE.broadcast(
                        &host,
                        &HapticsObservation {
                            stream,
                            sequence,
                            slot,
                            effect: HapticEffect::Rumble { low, high },
                        },
                    ),
                    Record::Haptics {
                        sequence,
                        slot,
                        first_frame,
                        samples,
                    } => HAPTICS_OBSERVE.broadcast(
                        &host,
                        &HapticsObservation {
                            stream,
                            sequence,
                            slot,
                            effect: HapticEffect::Pcm {
                                first_frame,
                                samples: samples.to_vec(),
                            },
                        },
                    ),
                    Record::Encoded(unit) => {
                        ENCODER_OBSERVE.broadcast(&host, &EncoderObservation { stream, unit })
                    }
                });
            let mut outcome = Decision::fulfilled();
            let mut delivered = false;
            SessionPlugins::report(&logger, name, &mut outcome, replies, |(), _, _| {
                delivered = true;
                None
            });
            // A failed observer gets a later fresh report, never a replay.
            // A revoked or differently scoped sibling cannot suspend a live
            // recipient of PCM or controller events on the same graph.
            destination.retry = (outcome.explanation().is_some()
                && !(live.source.is_some() && delivered))
                .then(|| Instant::now() + Duration::from_secs(1));
        }
        // Slow graphs cannot permanently starve the last one.
        destinations.rotate_left(1);
    }
    if let Some(source) = &live.source {
        source.retired.store(true, Ordering::Release);
    }
}

#[test]
fn retiring_a_desktop_cancels_pending_reports_and_cannot_rebind() {
    let live = Availability {
        play: Arc::new(AtomicBool::new(true)),
        source: None,
        desktop: Arc::default(),
    };
    let queued = live.clone();
    assert!(queued.active());
    assert!(std::ptr::eq(queued.delivery(), live.play.as_ref()));
    let source = Arc::new(AtomicBool::new(true));
    live.bind(source.clone());
    assert!(queued.active());
    let waiting = queued.delivery();
    assert!(std::ptr::eq(waiting, source.as_ref()));
    source.store(false, Ordering::Release);
    assert!(!waiting.load(Ordering::Acquire));
    assert!(!queued.active());
    let replacement = Arc::new(AtomicBool::new(true));
    live.bind(replacement.clone());
    assert!(!replacement.load(Ordering::Acquire));
    assert!(!queued.active());
    // The report queue has no authority to end the session.
    assert!(live.play.load(Ordering::Acquire));
}
