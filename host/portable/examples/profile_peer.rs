//! An independent controller preference and an optional v1 stream signal import.
//! The local profile is part of this same library. It gets no peer service
//! table. Only the outer adapter may sample the reviewed host import.
#![forbid(unsafe_code)]

use streaming_portable::{
    bindings::{
        Completion, Error, Host, Phase, Plan, Plugin, Reply, Request, Services, Status, Stream,
    },
    export_plugin,
};

fn invalid() -> Error {
    Error::new(
        Status::Invalid,
        "Unexpected profile request or service table",
        "No controller preference or phase was returned",
    )
}

#[derive(Default)]
struct LocalProfile(Option<Phase>);

impl Plugin for LocalProfile {
    fn prepare(&mut self, stream: &Stream, services: Services<'_>) -> Reply<Plan> {
        if services.available() {
            return Err(invalid());
        }
        Ok(Completion::fulfilled(Plan {
            invert_right_y: Some(stream.controller),
            ..Default::default()
        }))
    }

    fn event(&mut self, _: &Stream, phase: Phase, services: Services<'_>) -> Reply<()> {
        if services.available() {
            return Err(invalid());
        }
        self.0 = Some(phase);
        Ok(Completion::fulfilled(()))
    }

    fn invoke(&mut self, request: Request<'_>, output: &mut [u8]) -> Reply<usize> {
        if request != Request::new("local.profile", 1, "phase", &[]) || output.is_empty() {
            return Err(invalid());
        }
        output[0] = self.0.map_or(0, |phase| phase as u8);
        Ok(Completion::fulfilled(1))
    }
}

struct Adapter {
    local: Host,
    remote: u8,
}

const NO_SERVICE: u8 = 253;
const DENIED: u8 = 254;
const UNAVAILABLE: u8 = 255;

fn sample(services: Services<'_>) -> u8 {
    if !services.available() {
        return NO_SERVICE;
    }
    let mut response = [0; 17];
    let request = Request::new("example.session", 1, "signals", &[]);
    match services.invoke(request, &mut response) {
        Ok(reply) if reply.value > 0 && response[0] <= 31 => response[0],
        Err(error) if error.status == Status::Denied => DENIED,
        _ => UNAVAILABLE,
    }
}

impl Plugin for Adapter {
    fn prepare(&mut self, stream: &Stream, services: Services<'_>) -> Reply<Plan> {
        let mut plan = self.local.prepare(stream)?;
        self.remote = sample(services);
        // A service table alone is insufficient. Apply the peer's profile
        // only when it supplied valid flags for a controller-enabled PLAY.
        if stream.controller && self.remote < NO_SERVICE && self.remote & 8 != 0 {
            plan.value.stick_deadzone = Some(4096);
        }
        Ok(plan)
    }

    fn event(&mut self, stream: &Stream, phase: Phase, services: Services<'_>) -> Reply<()> {
        self.remote = sample(services);
        self.local.event(stream, phase)
    }

    fn invoke(&mut self, request: Request<'_>, output: &mut [u8]) -> Reply<usize> {
        if request != Request::new("example.preferences", 2, "profile", &[]) || output.len() < 2 {
            return Err(invalid());
        }
        let request = Request::new("local.profile", 1, "phase", &[]);
        let mut result = self.local.invoke(request, &mut output[..1])?;
        output[1] = self.remote;
        result.value = 2;
        Ok(result)
    }
}

export_plugin!(|| Ok(Adapter {
    local: Host::attach(LocalProfile::default())?,
    remote: NO_SERVICE,
}));
