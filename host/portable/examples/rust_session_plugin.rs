//! The same controller profile and per-instance phase query as the C fixture.
#![forbid(unsafe_code)]
use vibeshine_portable::{
    bindings::{Completion, Error, Phase, Plan, Plugin, Reply, Request, Services, Status, Stream},
    export_plugin,
};

#[derive(Default)]
struct Profile {
    last_phase: Option<Phase>,
}

impl Plugin for Profile {
    fn prepare(&mut self, _stream: &Stream, _services: Services<'_>) -> Reply<Plan> {
        Ok(Completion::fulfilled(Plan {
            stick_deadzone: Some(4096),
            invert_right_y: Some(true),
            rumble_percent: Some(50),
            ..Plan::default()
        }))
    }

    fn event(&mut self, _stream: &Stream, phase: Phase, _services: Services<'_>) -> Reply<()> {
        self.last_phase = Some(phase);
        Ok(Completion::fulfilled(()))
    }

    fn invoke(&mut self, request: Request<'_>, output: &mut [u8]) -> Reply<usize> {
        if (request.interface_id, request.major, request.operation)
            != ("example.session", 1, "phase")
        {
            return Err(Error::new(
                Status::Unsupported,
                "Only example.session/1 phase is implemented",
                "The plugin did not dispatch another operation",
            ));
        }
        if !request.data.is_empty() {
            return Err(Error::new(
                Status::Invalid,
                "A phase query requires empty input",
                "The plugin did not return a phase",
            ));
        }
        let first = output.first_mut().ok_or_else(|| {
            Error::new(
                Status::Limit,
                "A phase reply requires one byte",
                "The plugin did not return a phase",
            )
        })?;
        *first = self.last_phase.map_or(0, |p| p as u8);
        Ok(Completion::fulfilled(1))
    }
}

export_plugin!(|| Ok(Profile::default()));
