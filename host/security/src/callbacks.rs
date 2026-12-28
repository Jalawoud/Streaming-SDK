//! Host-selected entry points for trusted in-process extensions. These
//! permissions govern dispatch, independent of any outbound service grants.
use crate::{InterfaceError, Mediator, Operation};
use streaming_host_sdk::{
    hooks::HookStack,
    lifecycle::{CleanupResult, ProviderContext},
    outcome::Decision,
    session::{SessionEvent, SessionHooks, StreamInfo, StreamPlan},
    stream::ProviderResult,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Callback {
    Capability,
    DeviceStatus,
    Desktop,
    Prepare,
    Event,
    Application,
    Capture,
    Encoder,
    Audio,
    Input,
    Feedback,
}

impl Callback {
    pub const SESSION: [Self; 2] = [Self::Prepare, Self::Event];
    pub const STREAM: [Self; 6] = [
        Self::Application,
        Self::Capture,
        Self::Encoder,
        Self::Audio,
        Self::Input,
        Self::Feedback,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Capability => "client.capability",
            Self::DeviceStatus => "client.device_status",
            Self::Desktop => "client.desktop",
            Self::Prepare => "session.prepare",
            Self::Event => "session.event",
            Self::Application => "stream.application",
            Self::Capture => "stream.capture",
            Self::Encoder => "stream.encoder",
            Self::Audio => "stream.audio",
            Self::Input => "stream.input",
            Self::Feedback => "stream.feedback",
        }
    }
}

const INTERFACE: &str = "streaming.callback";
const MAJOR: u16 = 1;

/// Keep a clone in the host to withdraw a registration, including handlers
/// installed on already running provider threads.
#[derive(Clone)]
pub struct Callbacks(Mediator);

impl Callbacks {
    pub fn new(owner: impl Into<String>, approved: &[Callback]) -> Result<Self, InterfaceError> {
        Mediator::callbacks(
            owner,
            approved.iter().map(|point| Operation {
                interface: INTERFACE.into(),
                major: MAJOR,
                operation: point.name().into(),
            }),
        )
        .map(Self)
    }

    pub fn revoke(&self) {
        self.0.revoke();
    }

    pub fn permits(&self, callback: Callback) -> bool {
        self.0.allows(INTERFACE, MAJOR, callback.name())
    }

    /// Validate once and bind every handler to a revocable lease. A denied
    /// group is discarded before it can become part of a provider.
    pub fn append<H: ?Sized>(
        &self,
        point: Callback,
        stack: &mut HookStack<H>,
        mut group: HookStack<H>,
    ) {
        if group.is_empty() {
            return;
        }
        if let Some(lease) = self
            .0
            .lease(&self.0.binding().scope, INTERFACE, MAJOR, point.name())
        {
            group.guard(move || lease.active());
            stack.append(group);
        }
    }

    /// Recheck on the listener's thread, even for work already in a mailbox.
    /// The host must also recheck before applying a queued contribution.
    pub fn session(self, hooks: impl SessionHooks) -> impl SessionHooks {
        Listener {
            hooks,
            callbacks: self,
        }
    }
}

struct Listener<S> {
    hooks: S,
    callbacks: Callbacks,
}

impl<S: SessionHooks> SessionHooks for Listener<S> {
    fn prepare(
        &mut self,
        info: &StreamInfo,
        context: &ProviderContext,
        decision: &mut Decision,
    ) -> ProviderResult<StreamPlan> {
        if !self.callbacks.permits(Callback::Prepare) {
            return decision.fulfill(Ok(StreamPlan::default()));
        }
        self.hooks.prepare(info, context, decision)
    }

    fn event(
        &mut self,
        event: &SessionEvent,
        context: &ProviderContext,
        decision: &mut Decision,
    ) -> ProviderResult<()> {
        if !self.callbacks.permits(Callback::Event) {
            return decision.fulfill(Ok(()));
        }
        self.hooks.event(event, context, decision)
    }

    fn cleanup(&mut self) -> CleanupResult {
        // Revocation closes intake. It must never prevent release.
        self.hooks.cleanup()
    }
}
