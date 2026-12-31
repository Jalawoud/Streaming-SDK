//! Optional adapter for providers exposing one application-owned player.
//! Preparation and input remain separate so only the latter receives events.
use super::*;
use std::{
    num::NonZeroUsize,
    sync::{Condvar, Weak},
};
use streaming_host_sdk::{
    lifecycle::Cancellation,
    session::{StreamHooks, StreamInfo},
    stream::{FeedbackHooks, GamepadPreference, InputHooks},
};

type Factory = dyn Fn(&Logger, GamepadPreference) -> Result<Retained, LayerError> + Send + Sync;

/// Create one instance per independent controller resource. Clones share
/// ownership; the provider supplies the device, not a session identifier.
#[derive(Clone)]
pub struct SinglePlayer {
    name: &'static str,
    start: Arc<Factory>,
    current: Arc<Mutex<Weak<Reservation>>>,
}

struct Reservation {
    session: u64,
    preference: GamepadPreference,
    // None while a stream owns the route. Only its Drop can return it.
    parked: Mutex<Option<Parked>>,
    ready: Condvar,
}
struct Active {
    owner: Arc<Reservation>,
    route: Route,
}
impl Drop for Active {
    fn drop(&mut self) {
        let parked = self.route.park().unwrap_or(Parked(None));
        *self.owner.parked.lock().unwrap() = Some(parked);
        self.owner.ready.notify_one();
    }
}

impl SinglePlayer {
    pub fn new<B: Backend>(
        name: &'static str,
        open: impl Fn(ProviderContext) -> ProviderResult<B> + Send + Sync + 'static,
    ) -> Self {
        let open = Arc::new(open);
        Self {
            name,
            current: Default::default(),
            start: Arc::new(move |logger, preference| {
                let open = open.clone();
                Retained::start(logger, move |ctx| open(ctx.with_gamepad(preference)))
            }),
        }
    }

    fn reserve(
        &self,
        session: u64,
        preference: GamepadPreference,
        logger: &Logger,
    ) -> Result<Arc<Reservation>, &'static str> {
        let mut current = self
            .current
            .lock()
            .map_err(|_| "Controller reservation failed")?;
        if let Some(owner) = current.upgrade() {
            return (owner.session == session)
                .then_some(owner)
                .ok_or("Another application owns this controller");
        }
        let worker =
            (self.start)(logger, preference).map_err(|_| "Controller initialization failed")?;
        let owner = Arc::new(Reservation {
            session,
            preference,
            parked: Mutex::new(Some(Parked(Some(worker)))),
            ready: Condvar::new(),
        });
        *current = Arc::downgrade(&owner);
        Ok(owner)
    }

    fn connect(
        &self,
        info: StreamInfo,
        preference: GamepadPreference,
        logger: &Logger,
        cancel: &Cancellation,
    ) -> Result<Active, &'static str> {
        let owner = self.reserve(info.session_id, preference, logger)?;
        let mut parked = owner.parked.lock().unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while parked.is_none() {
            if !info.resuming || cancel.is_cancelled() || Instant::now() >= deadline {
                return Err("The previous controller route is still active");
            }
            parked = owner
                .ready
                .wait_timeout(parked, Duration::from_millis(20))
                .unwrap()
                .0;
        }
        let worker = match parked.as_mut().unwrap().0.take() {
            Some(worker) => worker,
            None => {
                (self.start)(logger, owner.preference).map_err(|_| "Controller reopen failed")?
            }
        };
        *parked = None;
        drop(parked);
        Ok(Active {
            owner,
            route: worker.attach(logger),
        })
    }
}

fn skipped(logger: &Logger, reason: &str) -> Decision {
    Decision::explained(
        logger,
        Warning::new(
            "Controller unavailable",
            reason,
            "The selected controller stays disconnected. No other device is used.",
        )
        .for_operation("client.gamepad", FailureAction::Degrade),
    )
}

impl StreamHooks for SinglePlayer {
    fn application(&self, info: &StreamInfo, ctx: &ProviderContext) {
        if !info.controller || ctx.cancellation().is_cancelled() {
            return;
        }
        match self.reserve(info.session_id, ctx.gamepad(), ctx.logger()) {
            Ok(owner) => ctx.defer_cleanup(move || {
                drop(owner);
                Ok(())
            }),
            Err(reason) => {
                let _ = skipped(ctx.logger(), reason);
            }
        }
    }

    fn input(
        &self,
        info: &StreamInfo,
        ctx: &ProviderContext,
        input: &mut InputHooks,
        feedback: &mut FeedbackHooks,
    ) {
        let info = *info;
        let preference = ctx.gamepad();
        let pads = self.clone();
        let logger = ctx.logger().clone();
        let output = Arc::new(Mutex::new(None::<Route>));
        let current = output.clone();
        let mut active: Option<Active> = None;
        // A slow device open or previous stream cleanup must not block desktop
        // input. Queue whole events in order, never just the latest snapshot.
        let helper = ctx.spawn_helper(
            NonZeroUsize::new(32).unwrap(),
            move |event: InputEvent, cancel| {
                if matches!(event,InputEvent::GamepadState{active_mask,..} if active_mask & 1 == 0)
                {
                    current.lock().unwrap().take();
                    active.take();
                    return;
                }
                if active.is_none() {
                    match pads.connect(info, preference, &logger, cancel) {
                        Ok(binding) => {
                            *current.lock().unwrap() = Some(binding.route.clone());
                            active = Some(binding);
                        }
                        Err(reason) => {
                            let _ = skipped(&logger, reason);
                            return;
                        }
                    }
                }
                if !cancel.is_cancelled() {
                    let _ = active.as_ref().unwrap().route.apply(event);
                }
            },
        );
        let logger = ctx.logger().clone();
        let mut refused = None;
        input.push_named(self.name, move |event, next, decision| {
            let Some(slot) = event.controller_slot() else {
                return next.call(event);
            };
            let reason = if !info.controller || slot != 0 {
                "This stream cannot use the requested controller slot"
            } else if helper
                .as_ref()
                .is_ok_and(|worker| worker.try_send(event).is_ok())
            {
                return decision.fulfill(Ok(()));
            } else {
                "The controller queue is full or retiring"
            };
            *decision = refused
                .get_or_insert_with(|| skipped(&logger, reason))
                .clone();
            Ok(())
        });
        let cancel = ctx.cancellation();
        feedback.push_named(self.name, move |(), _, decision| {
            let route = output.lock().unwrap().clone();
            if !cancel.is_cancelled()
                && let Some(route) = route
            {
                return Ok(route.feedback(decision));
            }
            decision.fulfill(Ok(Vec::new()))
        });
    }
}
