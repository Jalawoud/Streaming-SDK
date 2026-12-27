//! Transform the authorized value in place in the host's hook order. Return
//! the actual forwarded event or feedback, without injecting device input.
use super::*;
use host::{
    lifecycle::ProviderContext,
    session::StreamHooks,
    stream::{FeedbackHooks, GamepadFeedback, InputEvent, InputHooks},
};

struct Transform {
    peer: Peer,
    input: bool,
    feedback: bool,
    gamepad_only: bool,
}
fn transform<T: DeserializeOwned>(peer: &Peer, method: &str, value: impl Serialize) -> Result<T> {
    let reply = peer
        .invoke(method, &json(value)?)
        .map_err(|_| Error::failed("stream callback failed"))?;
    parse(&reply).map_err(|_| Error::failed("invalid transformed value"))
}
impl StreamHooks for Transform {
    fn input(
        &self,
        _: &StreamInfo,
        _: &ProviderContext,
        input: &mut InputHooks,
        feedback: &mut FeedbackHooks,
    ) {
        if self.input {
            let peer = self.peer.clone();
            let gamepad_only = self.gamepad_only;
            input.push(move |event, next, _| {
                if gamepad_only && event.controller_slot().is_none() {
                    return next.call(event);
                }
                let changed: InputEvent = transform(&peer, "session.input", event)?;
                if std::mem::discriminant(&changed) != std::mem::discriminant(&event)
                    || changed.controller_slot() != event.controller_slot()
                {
                    return Err(Error::failed("input type or slot changed").into());
                }
                next.call(changed)
            });
        }
        if self.feedback {
            let peer = self.peer.clone();
            feedback.push(move |(), next, _| {
                let events = next.call(())?;
                let changed: Vec<GamepadFeedback> = transform(&peer, "session.feedback", &events)?;
                if changed.len() != events.len()
                    || changed.iter().zip(&events).any(|(a, b)| {
                        a.pad != b.pad
                            || std::mem::discriminant(&a.effect)
                                != std::mem::discriminant(&b.effect)
                    })
                {
                    return Err(Error::failed("feedback kind or slot changed").into());
                }
                Ok(changed)
            });
        }
    }
}

pub(super) struct Filters {
    pub(super) peer: Option<Peer>,
    input: InputHooks,
    feedback: FeedbackHooks,
}
impl Filters {
    pub(super) fn new(peer: Option<Peer>) -> Self {
        Self {
            peer,
            input: InputHooks::default(),
            feedback: FeedbackHooks::default(),
        }
    }
    pub(super) fn install(&mut self, stream: &StreamInfo, ctx: &ProviderContext, cfg: &Config) {
        self.input = InputHooks::default();
        self.feedback = FeedbackHooks::default();
        if let Some(peer) = &self.peer {
            Transform {
                peer: peer.clone(),
                input: cfg.input,
                feedback: cfg.feedback,
                gamepad_only: false,
            }
            .input(stream, ctx, &mut self.input, &mut self.feedback)
        }
    }
    pub(super) fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        gamepad_call(&mut self.input, &mut self.feedback, method, input)
    }
}

pub(crate) fn gamepad_call(
    input_hooks: &mut InputHooks,
    feedback_hooks: &mut FeedbackHooks,
    method: &str,
    input: &[u8],
) -> Result<Vec<u8>> {
    let mut decision = Decision::default();
    match method {
        "input" if !input_hooks.is_empty() => {
            let mut output = None;
            input_hooks
                .run(
                    parse(input)?,
                    &mut decision,
                    std::result::Result::is_ok,
                    |event, d| {
                        output = Some(event);
                        d.fulfill(Ok(()))
                    },
                )
                .map_err(Error::failed)?;
            decision.check_result(true).map_err(Error::failed)?;
            json(output)
        }
        "feedback" if !feedback_hooks.is_empty() => {
            let mut events = Some(parse::<Vec<GamepadFeedback>>(input)?);
            let out = feedback_hooks
                .run(
                    (),
                    &mut decision,
                    |r| r.as_ref().ok().map(Vec::len),
                    |(), d| d.fulfill(Ok(events.take().unwrap_or_default())),
                )
                .map_err(Error::failed)?;
            decision.check_result(true).map_err(Error::failed)?;
            json(out)
        }
        _ => Err(Error::unsupported()),
    }
}

use host::lifecycle::CleanupFailure;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub(super) struct Application {
    peer: Peer,
    failed: Arc<AtomicBool>,
}
impl Application {
    pub(super) fn new(peer: Peer) -> Self {
        Self {
            peer,
            failed: Arc::new(AtomicBool::new(false)),
        }
    }
    pub(super) fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }
}
impl StreamHooks for Application {
    fn application(&self, stream: &StreamInfo, context: &ProviderContext) {
        let cleanup = self.peer.clone();
        let failed = self.failed.clone();
        // A callback can acquire resources and fail to acknowledge completion.
        // Arrange the matching release before any foreign code runs.
        context.defer_cleanup(move || {
            let released = cleanup
                .invoke("session.application.cleanup", &[])
                .is_ok_and(|v| v.is_empty());
            failed.store(!released, Ordering::Release);
            if released {
                Ok(())
            } else {
                Err(CleanupFailure::new(
                    "Application hook did not acknowledge release",
                ))
            }
        });
        let installed = json(stream)
            .and_then(|b| {
                crate::state::context::run_named(&self.peer, "session.application", &b, context)
            })
            .is_ok_and(|v| v.is_empty());
        self.failed.store(!installed, Ordering::Release);
    }
}

#[cfg(any(windows, test))]
pub(crate) fn gamepad_hooks(peer: Peer) -> impl StreamHooks {
    Transform {
        peer,
        input: true,
        feedback: true,
        gamepad_only: true,
    }
}

#[cfg(any(windows, test))]
pub(crate) fn preparation_hooks(peer: Peer) -> impl StreamHooks {
    Application::new(peer)
}
