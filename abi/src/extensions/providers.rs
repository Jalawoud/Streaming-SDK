//! Only immutable bindings and their original diagnostic sink cross threads.
//! The provider endpoint and all installed stacks stay on the opening thread.
use super::*;

pub(super) struct ApplicationFactory(pub Callback);

impl StreamHooks for ApplicationFactory {
    fn application(&self, stream: &StreamInfo, context: &ProviderContext) {
        self.0.open_provider("application", stream, context);
    }
}

impl Callback {
    // String registrations keep the original transform-only protocol.
    pub(super) fn open_provider(
        &self,
        provider: &str,
        stream: &StreamInfo,
        context: &ProviderContext,
    ) -> bool {
        if !self.scoped {
            return true;
        }
        let peer = self.peer.clone();
        let close = format!("extensions.{provider}.close/{}", self.name);
        let open = format!("extensions.{provider}.open/{}", self.name);
        let result = json(stream).and_then(|data| {
            run_named(&peer, &open, &data, context)?;
            context.defer_cleanup(move || {
                peer.invoke(&close, &data)
                    .map(|_| ())
                    .map_err(|_| CleanupFailure::new("Stream hook cleanup failed"))
            });
            Ok(())
        });
        if result.is_err() {
            let _ = context.logger().log_warning(
                "A stream hook could not open",
                "The trusted hook factory failed",
                "The host continues with the other hooks",
            );
            return false;
        }
        true
    }
}

pub(super) struct Application {
    // Run deferred cleanup before releasing the notifier's listeners.
    _scope: ProviderScope,
    notify: Box<dyn FnMut(ApplicationPhase)>,
}

impl Application {
    pub(super) fn new(bindings: &Bindings, logger: Logger) -> Self {
        let scope = ProviderScope::new(logger);
        let notify = Box::new(bindings.application(&scope.context()));
        scope.started();
        Self {
            notify,
            _scope: scope,
        }
    }

    pub(super) fn report(&mut self, phases: Vec<ApplicationPhase>) {
        for phase in phases {
            (self.notify)(phase);
        }
    }
}

#[derive(Deserialize, PartialEq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub(super) enum Provider {
    Application,
    Input,
    Audio,
    Encoder,
    #[cfg(any(
        target_os = "linux",
        windows,
        target_os = "macos",
        target_os = "android"
    ))]
    Capture,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProviderConfig {
    pub provider: Provider,
}

pub(super) struct Bound {
    pub bindings: Bindings,
    pub logger: Logger,
}

pub(super) struct Providers {
    // The scope unwinds while the installed hooks and peers are still alive.
    _scope: ProviderScope,
    pub bindings: Bindings,
    pub media: media::Media,
    input: InputHooks,
    feedback: FeedbackHooks,
    application: Option<Application>,
    selected: Option<Provider>,
    peer: Option<Peer>,
}

impl Providers {
    pub(super) fn new(
        bindings: Bindings,
        logger: Logger,
        peer: Option<Peer>,
        selected: Option<Provider>,
    ) -> Self {
        let scope = ProviderScope::new(logger.clone());
        let (input, feedback) = if selected.is_none_or(|s| s == Provider::Input) {
            bindings.input(&scope.context())
        } else {
            Default::default()
        };
        let media = media::Media::new(&bindings, &scope.context(), selected);
        let application =
            (selected == Some(Provider::Application)).then(|| Application::new(&bindings, logger));
        scope.started();
        Self {
            bindings,
            media,
            input,
            feedback,
            application,
            selected,
            peer,
            _scope: scope,
        }
    }

    fn peer(&self) -> Result<Peer> {
        self.peer
            .clone()
            .ok_or_else(|| Error::invalid("missing provider peer"))
    }
}

impl Endpoint for Providers {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match (self.selected, method) {
            (_, "info") => json(self.bindings.info()),
            (_, "plan") => json(self.bindings.plan()),
            (Some(Provider::Application), "application") => {
                self.application
                    .as_mut()
                    .ok_or_else(Error::unsupported)?
                    .report(parse(input)?);
                json(())
            }
            (None | Some(Provider::Input), "input") => {
                let event: InputEvent = parse(input)?;
                let mut out = None;
                let mut decision = Decision::default();
                self.input
                    .run(
                        event,
                        &mut decision,
                        |v| v.is_ok(),
                        |event, d| {
                            out = Some(event);
                            d.fulfill(Ok(()))
                        },
                    )
                    .map_err(Error::failed)?;
                decision.check_result(true).map_err(Error::failed)?;
                json(out)
            }
            (None | Some(Provider::Input), "feedback") => {
                let mut data: Vec<GamepadFeedback> = parse(input)?;
                let mut decision = Decision::default();
                let out = self
                    .feedback
                    .run(
                        (),
                        &mut decision,
                        |v| v.is_ok(),
                        |(), d| d.fulfill(Ok(std::mem::take(&mut data))),
                    )
                    .map_err(Error::failed)?;
                decision.check_result(true).map_err(Error::failed)?;
                json(out)
            }
            (None | Some(Provider::Audio), "audio") => self.media.audio(input),
            (None | Some(Provider::Encoder), "encoder") => self.media.encoder(&self.peer()?, input),
            #[cfg(any(
                target_os = "linux",
                windows,
                target_os = "macos",
                target_os = "android"
            ))]
            (None | Some(Provider::Capture), "capture") => self.media.capture(&self.peer()?, input),
            _ => Err(Error::unsupported()),
        }
    }
}
