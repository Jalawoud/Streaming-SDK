//! One bounded mailbox per listener. Neither provider code nor a blocking
//! send runs under a session lock. All plans share one slice of PLAY time.
use crate::Pairing;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use streaming_host_sdk::{
    lifecycle::ProviderContext,
    logging::{FailureAction, Logger, Warning},
    outcome::Decision,
    session::{Phase, SessionEvent, SessionHooks, StreamInfo, StreamPlan},
    stream::ProviderResult,
};
use streaming_host_services::{
    plugin_cleanup::worker_logger,
    stream_layers::{LayerError, SessionLayer},
};
use streaming_security::callbacks::{Callback, Callbacks};

const PREPARE_BUDGET: Duration = Duration::from_millis(100);

#[derive(Default, Clone)]
pub(super) struct Listeners {
    pub(super) cooperative: Option<Arc<streaming_host_sdk::participation::HostHooks>>,
    active: Arc<Vec<Listener>>,
    #[cfg(any(target_os = "linux", windows))]
    pub(super) connection: std::sync::Weak<crate::client::stream::Session>,
    pub(super) subject: streaming_security::session::Subject,
    #[cfg(any(target_os = "linux", windows))]
    pub(super) processors: Arc<Vec<super::processing::Source>>,
    #[cfg(any(target_os = "linux", windows))]
    pub(super) cpu: Arc<Vec<super::cpu::Binding>>,
    #[cfg(any(target_os = "linux", windows))]
    pub(super) frames: Arc<Vec<super::graph::FramePlanSource>>,
    #[cfg(any(target_os = "linux", windows))]
    pub(super) monitor: Option<streaming_host_module_state::interfaces::SessionMonitor>,
}

#[derive(Clone)]
struct Listener {
    #[cfg(any(target_os = "linux", windows))]
    receipts: Option<super::preferences::Receipts>,
    callbacks: Callbacks,
    layer: Arc<SessionLayer>,
    logger: Logger,
}

impl Pairing {
    /// Install the approved linked registrations before opening sessions.
    pub fn with_participation(
        mut self,
        hooks: streaming_host_sdk::participation::HostHooks,
    ) -> Result<Self, crate::Error> {
        if self.extensions.listeners.cooperative.is_some() {
            return Err("host hooks already installed".into());
        }
        self.extensions.listeners.cooperative = Some(Arc::new(hooks));
        Ok(self)
    }

    /// Subscribe a trusted session listener. It cannot veto a launch. A
    /// stalled listener does not block another listener or the media loop.
    pub fn with_session_hooks(mut self, hooks: impl SessionHooks) -> Self {
        let logger = streaming_host_module_state::diagnostic_logger(crate::log_owner::SESSION);
        self.extensions.listeners.add(hooks, &logger);
        self
    }

    /// Register a trusted listener under host-selected, revocable permissions.
    pub fn with_mediated_session_hooks(
        mut self,
        hooks: impl SessionHooks,
        callbacks: Callbacks,
    ) -> Self {
        let logger = streaming_host_module_state::diagnostic_logger(crate::log_owner::SESSION);
        self.extensions
            .listeners
            .start_mediated(&logger, callbacks, move |_| Ok(hooks));
        self
    }

    /// Construct a trusted listener on its owner thread. Startup, callbacks
    /// and destruction share that thread. A failed or late factory leaves
    /// the other listeners intact. The distribution supplies its scoped log.
    pub fn with_session_hook_factory<S: SessionHooks>(
        mut self,
        logger: &Logger,
        factory: impl FnOnce(ProviderContext) -> ProviderResult<S> + Send + 'static,
    ) -> Self {
        self.extensions.listeners.start(logger, factory);
        self
    }
}

fn warn(logger: &Logger, reason: &'static str) {
    let _ = logger.log_warning(
        "A session hook could not complete",
        reason,
        "The host skips this contribution or notification and continues the stream lifecycle",
    );
}

impl Listeners {
    #[cfg(any(target_os = "linux", windows))]
    pub(super) fn add_graph(
        &mut self,
        hooks: impl SessionHooks,
        logger: &Logger,
        receipts: Option<super::preferences::Receipts>,
    ) {
        let slot = self.active.len();
        self.add(hooks, logger);
        if let Some(listener) = Arc::make_mut(&mut self.active).get_mut(slot) {
            listener.receipts = receipts;
        }
    }

    pub(super) fn add(&mut self, hooks: impl SessionHooks, logger: &Logger) {
        self.start(logger, move |_| Ok(hooks));
    }

    fn start<S: SessionHooks>(
        &mut self,
        logger: &Logger,
        factory: impl FnOnce(ProviderContext) -> ProviderResult<S> + Send + 'static,
    ) {
        let owner = format!("builtin:session-{}", self.active.len());
        let callbacks =
            Callbacks::new(owner, &Callback::SESSION).expect("valid host callback list");
        self.start_mediated(logger, callbacks, factory);
    }

    fn start_mediated<S: SessionHooks>(
        &mut self,
        logger: &Logger,
        callbacks: Callbacks,
        factory: impl FnOnce(ProviderContext) -> ProviderResult<S> + Send + 'static,
    ) {
        let logger = worker_logger(logger);
        let listener = callbacks.clone();
        match SessionLayer::start_with_context(logger.clone(), move |context| {
            factory(context).map(|hooks| listener.session(hooks))
        }) {
            Ok(layer) => Arc::make_mut(&mut self.active).push(Listener {
                #[cfg(any(target_os = "linux", windows))]
                receipts: None,
                callbacks,
                layer: Arc::new(layer),
                logger,
            }),
            Err(error) => {
                let _ = logger.log_warning(
                    "Could not start a session listener",
                    match error {
                        LayerError::TimedOut(_) => "Listener startup missed the 250 ms deadline",
                        LayerError::Provider(..) => "The listener factory reported an error",
                        _ => "The session listener thread was unavailable",
                    },
                    "Streams continue without this listener's preferences and notifications",
                );
            }
        }
    }

    pub(super) fn send(&self, event: SessionEvent) {
        #[cfg(any(target_os = "linux", windows))]
        if event.phase != Phase::Preparing
            && let Some(monitor) = &self.monitor
        {
            monitor.record(event);
        }
        for listener in self.active.iter() {
            if listener.callbacks.permits(Callback::Event)
                && let Err(error) = listener.layer.notify(event)
            {
                listener.unavailable(error);
            }
        }
    }

    pub(super) fn needs_watch(&self) -> bool {
        // A client graph may read CURRENT without subscribing to events.
        #[cfg(any(target_os = "linux", windows))]
        if self.monitor.is_some() {
            return true;
        }
        #[cfg(any(target_os = "linux", windows))]
        if !self.frames.is_empty() || !self.processors.is_empty() || !self.cpu.is_empty() {
            return true;
        }
        self.cooperative.is_some() || !self.active.is_empty()
    }

    pub(super) fn prepare(
        &self,
        info: StreamInfo,
        until: Instant,
    ) -> (
        StreamPlan,
        Option<super::Leased<streaming_host_sdk::session::ColorMatrix>>,
        super::processing::Plans,
        Watch,
    ) {
        #[cfg(any(target_os = "linux", windows))]
        if let Some(monitor) = &self.monitor {
            monitor.record(SessionEvent {
                stream: info,
                phase: Phase::Preparing,
            });
        }
        let now = Instant::now();
        let deadline = now + PREPARE_BUDGET;
        let mut processing = super::processing::Plans::default();
        // Collect the authorized observation leases before any synchronous
        // request can consume the PLAY budget. This step never calls a worker.
        // Delivery still starts below and rechecks the live PLAY and scope.
        #[cfg(any(target_os = "linux", windows))]
        for source in self.processors.iter() {
            if deadline >= until || Instant::now() >= deadline {
                break;
            }
            source.register_observers(&mut processing, &info, &self.subject);
        }
        let mut replies = Vec::with_capacity(self.active.len());
        for listener in self.active.iter() {
            if !listener.callbacks.permits(Callback::Prepare) {
                continue;
            }
            if deadline >= until {
                // Never spend the last part of a nearly expired launch on
                // optional preferences. Still deliver lifecycle notifications.
                warn(
                    &listener.logger,
                    "Too little PLAY time remains to request a session plan",
                );
                continue;
            }
            match listener.layer.prepare(info, deadline) {
                Ok(receipt) => replies.push((listener, receipt)),
                Err(error) => listener.unavailable(error),
            }
        }
        let linked = self
            .cooperative
            .as_ref()
            .filter(|p| p.application_launch_transform.active(&info.app_id));
        #[cfg(any(target_os = "linux", windows))]
        let processing_needed = !self.processors.is_empty()
            || !self.frames.is_empty()
            || self.active.iter().any(|l| l.receipts.is_some());
        #[cfg(target_os = "macos")]
        let (processing_needed, color) = (false, None);
        let generation =
            (processing_needed || linked.is_some()).then(|| Arc::new(AtomicBool::new(true)));
        let mut watch = Watch(Some(Subscription {
            #[cfg(any(target_os = "linux", windows))]
            media_source: None,
            generation: generation.clone(),
            info,
            listeners: self.clone(),
            phase: Phase::Preparing,
        }));
        watch.notify(Phase::Preparing);
        #[cfg(any(target_os = "linux", windows))]
        let color = self.frames.iter().find_map(|source| {
            if deadline >= until || Instant::now() >= deadline {
                warn(
                    &streaming_host_module_state::diagnostic_logger(crate::log_owner::SESSION),
                    "Too little PLAY time remains to request a frame plan",
                );
                return None;
            }
            source.prepare(&info, &self.subject, generation.as_ref()?, deadline)
        });
        if let (Some(gate), Some(points)) = (&generation, linked) {
            processing.add_linked(info, points.clone(), gate.clone());
        }
        #[cfg(any(target_os = "linux", windows))]
        if let Some(generation) = generation.clone() {
            for source in self.processors.iter() {
                if deadline >= until || Instant::now() >= deadline {
                    warn(
                        &streaming_host_module_state::diagnostic_logger(crate::log_owner::SESSION),
                        "Too little PLAY time remains for optional endpoint processing",
                    );
                    break;
                }
                source.prepare(&mut processing, &info, &self.subject, &generation, deadline);
            }
            processing.pcm_filter.start(
                info,
                &self.subject,
                generation.clone(),
                &self.connection,
                deadline,
            );
            processing.pcm.start_samples(
                info,
                &self.subject,
                generation.clone(),
                &self.connection,
                false,
            );
            processing.haptics.start_samples(
                info,
                &self.subject,
                generation.clone(),
                &self.connection,
                true,
            );
            processing.pads.start_samples(
                info,
                &self.subject,
                generation.clone(),
                &self.connection,
                true,
            );
            processing
                .captures
                .start(info, &self.subject, generation.clone());
            processing
                .observations
                .start(info, &self.subject, generation);
        }
        #[cfg(any(target_os = "linux", windows))]
        let mut preferences = super::preferences::Fields::default();
        let mut result = StreamPlan::default();
        for (listener, receive) in replies {
            match receive.wait_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(_) if !listener.callbacks.permits(Callback::Prepare) => {
                    warn(
                        &listener.logger,
                        "The listener's permission was withdrawn during preparation",
                    );
                }
                Ok(plan) => {
                    #[cfg(any(target_os = "linux", windows))]
                    if let Some(pending) = &listener.receipts {
                        let Some(receipt) = pending.take(&info) else {
                            warn(
                                &listener.logger,
                                "The session preference could not be matched to this PLAY",
                            );
                            continue;
                        };
                        preferences.accept(&result, receipt);
                    }
                    let _ = merge(&mut result, plan, &listener.logger, None);
                }
                Err(error) => listener.unavailable(error),
            }
        }
        #[cfg(any(target_os = "linux", windows))]
        {
            processing.preferences = preferences.bind(generation);
        }
        (result, color, processing, watch)
    }
}

impl Listener {
    fn unavailable(&self, error: LayerError) {
        warn(
            &self.logger,
            match error {
                LayerError::Busy(_) => "The session listener queue is full",
                LayerError::TimedOut(_) => "The session plan missed the shared PLAY hook deadline",
                LayerError::Provider(..) => "The listener failed to confirm a session plan",
                _ => "The session listener is unavailable",
            },
        );
    }
}

/// Preserve the first correction for the aggregate reply and warn for
/// every field. Earlier valid contributions retain their own priority.
pub(super) fn merge(
    plan: &mut StreamPlan,
    next: StreamPlan,
    logger: &Logger,
    audit_id: Option<u64>,
) -> Option<Decision> {
    let mut correction = None;
    plan.merge(next, |cause| {
        let mut warning = Warning::new(
            "Ignored an invalid session preference",
            cause,
            "The host keeps the valid fields and can use another suggestion for this setting.",
        )
        .for_operation("session.prepare", FailureAction::Degrade);
        warning.audit_id = audit_id;
        let decision = Decision::explained(logger, warning);
        correction.get_or_insert(decision);
    });
    correction
}

#[derive(Default)]
pub(in crate::moonlight) struct Watch(Option<Subscription>);

struct Subscription {
    #[cfg(any(target_os = "linux", windows))]
    media_source: Option<Arc<super::media_sources::Source>>,
    generation: Option<Arc<AtomicBool>>,
    info: StreamInfo,
    listeners: Listeners,
    phase: Phase,
}

impl Watch {
    #[cfg(any(target_os = "linux", windows))]
    pub(super) fn with_media_source(
        mut self,
        source: Option<Arc<super::media_sources::Source>>,
    ) -> Self {
        if let Some(subscription) = &mut self.0 {
            subscription.media_source = source;
        }
        self
    }

    pub(in crate::moonlight) fn session_id(&self) -> Option<u64> {
        self.0.as_ref().map(|s| s.info.session_id)
    }

    fn notify(&mut self, phase: Phase) {
        if let Some(subscription) = self.0.as_mut() {
            subscription.phase = phase;
            let event = SessionEvent {
                stream: subscription.info,
                phase,
            };
            subscription.listeners.send(event);
        }
    }

    pub(in crate::moonlight) fn activate(&mut self) {
        self.notify(Phase::Activated);
    }

    pub(in crate::moonlight) fn connected(&mut self) {
        self.notify(Phase::Connected);
    }

    // Retire generation-local processing before any notification, even
    // if an endpoint or application is still finishing on another thread.
    fn retire(&self) {
        #[cfg(any(target_os = "linux", windows))]
        if let Some(source) = self.0.as_ref().and_then(|s| s.media_source.as_ref()) {
            source.retire();
        }
        if let Some(gate) = self.0.as_ref().and_then(|s| s.generation.as_ref()) {
            gate.store(false, Ordering::Release);
        }
    }

    pub(in crate::moonlight) fn pause(&mut self) {
        self.retire();
        self.notify(Phase::Paused);
    }

    pub(in crate::moonlight) fn reattach(&mut self) {
        // The new generation now owns the final release notification.
        self.retire();
        self.0.take();
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.retire();
        if let Some(subscription) = &self.0 {
            let aborted = subscription.phase == Phase::Preparing
                || (subscription.info.resuming && subscription.phase == Phase::Activated);
            self.notify(if aborted {
                Phase::Aborted
            } else {
                Phase::Ended
            });
        }
    }
}
