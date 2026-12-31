//! Opt-in one-packet PCM pipeline. The audio owner copies fixed-size packets
//! and never waits for a broker, a worker, a database or a completion. Only
//! the matching, still authorized result may replace the previous packet.
use super::*;
use crate::client::stream::Session;
use std::sync::{Weak, atomic::AtomicU64};
use streaming_host_sdk::{
    logging::{FailureAction, Warning},
    session::processing::PCM_FILTER,
};

const MAX_FRAMES: usize = 480;
const MAX_DISPATCH: Duration = Duration::from_millis(25);

#[derive(Default)]
pub(in crate::moonlight::extensions) struct PcmFilter {
    candidates: Vec<Destination>,
    selected: Option<(Arc<Route>, SyncSender<Job>)>,
}

struct Route {
    live: Availability,
    lease: PlanLease,
    frames: usize,
    next: AtomicU64,
    in_use: AtomicBool,
    missed: AtomicBool,
}

impl Route {
    fn active(&self) -> bool {
        self.lease.active() && self.live.can_offer()
    }
}

#[derive(Clone, Copy)]
struct Packet {
    first: u64,
    samples: [[i16; 2]; MAX_FRAMES],
}

struct Job {
    input: Packet,
    deadline: Instant,
    open: Arc<AtomicBool>,
    reply: SyncSender<Packet>,
}

impl Job {
    fn current(&self, route: &Route) -> bool {
        self.open.load(Ordering::Acquire)
            && route.next.load(Ordering::Acquire) == self.input.first + route.frames as u64
            && route.active()
    }
}

impl PcmFilter {
    pub(in crate::moonlight::extensions) fn register(
        &mut self,
        graph: &Arc<SessionInterfaces>,
        grants: &[Grant],
        stream: &StreamInfo,
        subject: &Subject,
    ) {
        self.candidates.extend(Destination::for_play(
            PCM_FILTER.name(),
            graph,
            grants,
            stream,
            subject,
        ));
    }

    pub(in crate::moonlight::extensions) fn start(
        &mut self,
        stream: StreamInfo,
        subject: &Subject,
        play: Arc<AtomicBool>,
        session: &Weak<Session>,
    ) {
        let mut candidates = std::mem::take(&mut self.candidates);
        let Some(target) = candidates.pop() else {
            return;
        };
        let Some(source) = Source::for_play(subject, session, false, 0) else {
            return;
        };
        let logger = streaming_host_module_state::diagnostic_logger("vibeshine-core.session");
        // Count writers, not the broker's own hook invocation grant.
        // Registration permits just one participant per filter graph.
        if !candidates.is_empty() || target.leases.len() != 1 {
            let _ = logger.log_warning(
                "Desktop audio filter skipped",
                "More than one approved writer claims this PLAY",
                "The host retains the original mix and applies the remaining audio plans",
            );
            return;
        }
        if !stream.audio || !matches!(stream.audio_duration_ms, 5 | 10) {
            return;
        }
        let route = Arc::new(Route {
            live: Availability {
                play,
                source: Some(source),
                #[cfg(any(windows, test))]
                desktop: Arc::default(),
            },
            lease: target.leases[0].clone(),
            frames: stream.audio_duration_ms as usize * 48,
            next: AtomicU64::default(),
            in_use: AtomicBool::default(),
            missed: AtomicBool::default(),
        });
        let (send, receive) = mpsc::sync_channel(1);
        let worker = route.clone();
        let log = logger.clone();
        let subject = subject.clone();
        match std::thread::Builder::new()
            .name("session-pcm-filter".into())
            .spawn(move || run(worker, receive, target, stream, subject, log))
        {
            Ok(_) => self.selected = Some((route, send)),
            Err(_) => {
                let _ = logger.log_warning(
                    "Desktop audio filter unavailable",
                    "The host could not start the processing thread",
                    "The host retains the original mix and applies the remaining audio plans",
                );
            }
        }
    }

    #[cfg(windows)]
    pub(in crate::moonlight::extensions) fn enabled(&self) -> bool {
        self.selected.is_some()
    }

    #[cfg(windows)]
    pub(in crate::moonlight::extensions) fn bind_desktop(&self, source: &Arc<AtomicBool>) {
        if let Some((route, _)) = &self.selected {
            if !streaming_host_module_state::media_observers::eligible_user_session()
                .unwrap_or(false)
            {
                source.store(false, Ordering::Release);
            }
            route.live.bind(source.clone());
        }
    }

    pub(in crate::moonlight::extensions) fn open(
        &self,
    ) -> Option<impl FnMut(&mut [[i16; 2]]) + Send + use<>> {
        let (route, queue) = self.selected.as_ref()?;
        if !route.lease.active() || route.in_use.swap(true, Ordering::AcqRel) {
            return None;
        }
        let (reply, receive) = mpsc::sync_channel(1);
        let mut endpoint = Endpoint {
            route: route.clone(),
            queue: queue.clone(),
            reply,
            receive,
            previous: None,
            open: Arc::new(AtomicBool::new(true)),
        };
        Some(move |mix: &mut [[i16; 2]]| endpoint.apply(mix))
    }
}

struct Endpoint {
    route: Arc<Route>,
    queue: SyncSender<Job>,
    open: Arc<AtomicBool>,
    reply: SyncSender<Packet>,
    receive: Receiver<Packet>,
    previous: Option<Packet>,
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        self.open.store(false, Ordering::Release);
        self.route.in_use.store(false, Ordering::Release);
    }
}

impl Endpoint {
    fn apply(&mut self, mix: &mut [[i16; 2]]) {
        let route = &self.route;
        if mix.len() != route.frames || !route.active() {
            self.previous = None;
            return;
        }
        let completed = self.receive.try_recv().ok();
        let mut input = Packet {
            first: route.next.fetch_add(route.frames as u64, Ordering::AcqRel),
            samples: [[0; 2]; MAX_FRAMES],
        };
        input.samples[..mix.len()].copy_from_slice(mix);
        let request = Job {
            input,
            deadline: Instant::now() + MAX_DISPATCH,
            open: self.open.clone(),
            reply: self.reply.clone(),
        };
        match self.queue.try_send(request) {
            Err(TrySendError::Disconnected(_)) => {
                self.previous = None;
                return;
            }
            Err(TrySendError::Full(_)) => route.missed.store(true, Ordering::Release),
            Ok(()) => {}
        }
        // No late reply can spill into another packet, PLAY or source reopen.
        let previous = self.previous.replace(input);
        if !route.active() {
            self.previous = None;
            return;
        }
        if let Some(original) = previous {
            let output = completed
                .filter(|p| p.first == original.first)
                .unwrap_or_else(|| {
                    route.missed.store(true, Ordering::Release);
                    original
                });
            mix.copy_from_slice(&output.samples[..route.frames]);
        } else {
            // Prime exactly one packet of fixed latency, only after opt-in.
            mix.fill([0; 2]);
        }
    }
}

fn run(
    route: Arc<Route>,
    receive: Receiver<Job>,
    target: Destination,
    stream: StreamInfo,
    subject: Subject,
    logger: Logger,
) {
    let mut window = Instant::now();
    let mut frames = 0usize;
    let mut retry = None;
    while route.live.active() && route.lease.active() {
        let job = match receive.recv_timeout(MAX_AGE) {
            Ok(job) => job,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        if window.elapsed() >= Duration::from_secs(1) {
            if route.missed.swap(false, Ordering::AcqRel) {
                let _ = logger.log_warning(
                    "Desktop audio filter skipped packets",
                    "The processing queue or delivery deadline was exceeded",
                    "The original stereo packets were used",
                );
            }
            window = Instant::now();
            frames = 0;
        }
        if frames + route.frames > 48_000 + MAX_FRAMES
            || !job.current(&route)
            || !route.live.ready()
        {
            continue;
        }
        frames += route.frames;
        // Back off after invalid responses. A legitimate abstention leaves the
        // next packet eligible. Do not flood diagnostics or retry this packet.
        let result = if retry.is_some_and(|at| Instant::now() < at) {
            job.input
        } else {
            transform(&job, &route, &target, &stream, &subject, &logger).unwrap_or_else(|()| {
                retry = Some(Instant::now() + Duration::from_secs(1));
                job.input
            })
        };
        if job.current(&route) && route.live.ready() && Instant::now() < job.deadline {
            let _ = job.reply.try_send(result);
        }
    }
}

fn transform(
    job: &Job,
    route: &Route,
    target: &Destination,
    stream: &StreamInfo,
    subject: &Subject,
    logger: &Logger,
) -> Result<Packet, ()> {
    let mut output = job.input;
    let authorized = || job.current(route);
    for (i, chunk) in output.samples[..route.frames]
        .chunks_exact_mut(PcmObservation::MAX_FRAMES)
        .enumerate()
    {
        if !authorized() || Instant::now() >= job.deadline || !route.live.ready() {
            return Ok(job.input);
        }
        let input = PcmObservation {
            stream: *stream,
            first_frame: job.input.first + (i * PcmObservation::MAX_FRAMES) as u64,
            samples: chunk.to_vec(),
        };
        let replies = target
            .graph
            .builtin_for_observation(
                &target.grants,
                stream,
                subject,
                route.live.delivery(),
                &authorized,
                job.deadline,
            )
            .map_err(|_| InterfaceError::Unavailable)
            .and_then(|host| PCM_FILTER.broadcast(&host, &input));
        let mut accepted = None;
        SessionPlugins::report(
            logger,
            PCM_FILTER.name(),
            &mut Decision::default(),
            replies,
            |replacement, audit, _| {
                let Some(samples) = replacement else {
                    accepted = Some(false);
                    return None;
                };
                if samples.len() != chunk.len() {
                    let mut warning = Warning::new(
                        "Desktop audio replacement rejected",
                        "The response changed the number of stereo frames",
                        "The host retains the entire original packet",
                    )
                    .for_operation(PCM_FILTER.name(), FailureAction::Degrade);
                    warning.audit_id = audit;
                    return Some(Decision::explained(logger, warning));
                }
                chunk.copy_from_slice(&samples);
                accepted = Some(true);
                None
            },
        );
        if !accepted.ok_or(())? {
            return Ok(job.input);
        }
    }
    Ok(output)
}
