//! Reuse an SDK 0.7 session provider unchanged. The small outer wrapper
//! implements the same test-only phase query as the other language examples.

use streaming_host_sdk::{
    lifecycle::ProviderContext,
    logging::Logger,
    outcome::Decision,
    session::{SessionHooks, StreamInfo, StreamPlan},
    stream::ProviderResult,
};
use streaming_portable_session::{
    bindings::{Completion, Error, Phase, Plan, Plugin, Reply, Request, Services, Status, Stream},
    export::Hooks,
    export_plugin,
};

struct Controller;

impl SessionHooks for Controller {
    fn prepare(
        &mut self,
        _: &StreamInfo,
        _: &ProviderContext,
        decision: &mut Decision,
    ) -> ProviderResult<StreamPlan> {
        decision.fulfill(Ok(StreamPlan {
            stick_deadzone: Some(4096),
            invert_right_y: Some(true),
            rumble_percent: Some(50),
            ..Default::default()
        }))
    }
}

struct Example {
    hooks: Hooks,
    last: Option<Phase>,
}

impl Plugin for Example {
    fn prepare(&mut self, stream: &Stream, services: Services<'_>) -> Reply<Plan> {
        self.hooks.prepare(stream, services)
    }

    fn event(&mut self, stream: &Stream, phase: Phase, services: Services<'_>) -> Reply<()> {
        let completion = self.hooks.event(stream, phase, services)?;
        self.last = Some(phase);
        Ok(completion)
    }

    fn invoke(&mut self, request: Request<'_>, output: &mut [u8]) -> Reply<usize> {
        let fail = |status, reason| Error::new(status, reason, "No session phase was returned");
        if (request.interface_id, request.major, request.operation)
            != ("example.session", 1, "phase")
        {
            return Err(fail(
                Status::Unsupported,
                "Only example.session/1 phase is implemented",
            ));
        }
        if !request.data.is_empty() {
            return Err(fail(Status::Invalid, "Phase queries require empty input"));
        }
        let slot = output
            .first_mut()
            .ok_or_else(|| fail(Status::Limit, "A phase reply requires one byte"))?;
        *slot = self.last.map_or(0, |phase| phase as u8);
        Ok(Completion::fulfilled(1))
    }

    fn close(&mut self) -> Reply<()> {
        self.hooks.close()
    }
}

export_plugin!(|| Ok(Example {
    hooks: Hooks::start(Logger::stderr("example.controller"), |_| Ok(Controller))?,
    last: None,
}));
