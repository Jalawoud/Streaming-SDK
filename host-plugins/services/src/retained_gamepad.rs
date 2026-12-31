//! One bounded, thread-affine gamepad backend per application. The host
//! supplies the authorized factory; no global device or fallback is selected.
mod single;
use crate::{
    plugin_cleanup::worker_logger,
    stream_layers::{LayerError, ServiceLayer},
};
pub use single::SinglePlayer;
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use streaming_host_sdk::{
    lifecycle::ProviderContext,
    logging::{FailureAction, Logger, Warning},
    outcome::{Completion, Decision},
    stream::{GamepadFeedback, InputEvent, ProviderResult},
};

/// All calls run on the same worker, including initial device creation.
/// `park` must neutralize held input and retire devices that cannot reset.
pub trait Backend: 'static {
    fn attach(&mut self) -> Decision;
    fn apply(&mut self, event: InputEvent) -> Decision;
    fn feedback(&mut self, decision: &mut Decision) -> Vec<GamepadFeedback>;
    fn park(&mut self) -> Decision;
}

enum Request {
    Attach,
    Apply(InputEvent),
    Feedback,
    Park,
}

type Reply = Completion<Vec<GamepadFeedback>>;
type Worker = ServiceLayer<Request, Reply>;
const BUDGET: Duration = Duration::from_millis(100);

/// A retired route returns no ticket. A ticket with no worker requires reopening.
pub struct Parked(pub Option<Retained>);

/// Application-owned worker. Attach consumes it; only a successful park
/// can return the worker for reuse by another stream.
pub struct Retained(Worker);

impl Retained {
    pub fn start<B: Backend>(
        logger: &Logger,
        open: impl FnOnce(ProviderContext) -> ProviderResult<B> + Send + 'static,
    ) -> Result<Self, LayerError> {
        Worker::start_with_context(logger, move |ctx| {
            let mut backend = open(ctx)?;
            Ok(move |request| {
                Completion::run(|decision| {
                    match request {
                        Request::Attach => *decision = backend.attach(),
                        Request::Apply(event) => *decision = backend.apply(event),
                        Request::Feedback => return backend.feedback(decision),
                        Request::Park => *decision = backend.park(),
                    }
                    Vec::new()
                })
            })
        })
        .map(Self)
    }
    pub fn attach(self, logger: &Logger) -> Route {
        let route = Route(Arc::new(Inner {
            state: Mutex::new(RouteState {
                pad: Some(self),
                skipped: None,
            }),
            logger: worker_logger(logger),
        }));
        let _ = route.invoke(Request::Attach);
        route
    }
}

/// All clones belong to one stream. Parking any clone retires all of them.
#[derive(Clone)]
pub struct Route(Arc<Inner>);
struct Inner {
    state: Mutex<RouteState>,
    logger: Logger,
}
struct RouteState {
    pad: Option<Retained>,
    skipped: Option<Decision>,
}
impl Route {
    fn invoke(&self, request: Request) -> Reply {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        let (cause, effect) = if let Some(pad) = &state.pad {
            let worker = &pad.0;
            if let Ok(reply) = worker.invoke(request, Instant::now() + BUDGET) {
                state.skipped = None;
                return reply;
            }
            (
                "The controller worker did not acknowledge this request in time",
                "The host cannot confirm delivery and does not replay the request. Desktop input remains available",
            )
        } else {
            (
                "This stream's controller route was retired",
                "The old stream cannot read or change the retained controller",
            )
        };
        Reply {
            result: Vec::new(),
            decision: state
                .skipped
                .get_or_insert_with(|| self.skipped(cause, effect))
                .clone(),
        }
    }

    fn skipped(&self, cause: &str, effect: &str) -> Decision {
        Decision::explained(
            &self.0.logger,
            Warning::new("Persistent controller request skipped", cause, effect)
                .for_operation("client.gamepad", FailureAction::Degrade),
        )
    }

    pub fn apply(&self, event: InputEvent) -> Decision {
        self.invoke(Request::Apply(event)).decision
    }

    pub fn feedback(&self, decision: &mut Decision) -> Vec<GamepadFeedback> {
        let reply = self.invoke(Request::Feedback);
        *decision = reply.decision;
        reply.result
    }

    pub fn park(&self) -> Option<Parked> {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        let pad = state.pad.take()?;
        state.skipped = None;
        drop(state);
        let worker = &pad.0;
        if let Ok(reply) = worker.invoke(Request::Park, Instant::now() + BUDGET) {
            Some(Parked(
                (reply.decision == Decision::fulfilled()).then_some(pad),
            ))
        } else {
            let _ = self.0.logger.log_warning(
                "Player one release unconfirmed",
                "The controller worker did not acknowledge the pause",
                "The host retires this worker and can create a fresh controller on resume",
            );
            Some(Parked(None))
        }
    }
}

#[cfg(test)]
mod tests;
