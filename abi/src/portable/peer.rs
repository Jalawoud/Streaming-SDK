//! Adapt an attached language peer through the same v1 plugin table as a
//! linked plugin. Only prepare and event may borrow a host service.
use super::*;
use serde::de::DeserializeOwned;

pub(super) struct Attached<const OBSERVE: bool>(pub Peer);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Callback {
    pub stream: StreamInfo,
    #[serde(default)]
    pub services: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<u32>,
}

impl<const OBSERVE: bool> Attached<OBSERVE> {
    fn send<T: DeserializeOwned>(
        &self,
        method: &str,
        stream: &vs::Stream,
        phase: Option<vs::Phase>,
        services: vs::Services<'_>,
    ) -> vs::Reply<T> {
        let input = json(Callback {
            stream: stream_info(stream),
            services: services.available(),
            phase: phase.map(|p| p as u32),
        })
        .map_err(invalid)?;
        let reply = if services.available() {
            self.0.invoke_scoped(method, &input, |operation, data| {
                if operation != "portable.invoke" {
                    return Err(Error::unsupported());
                }
                invoke(data, |request, output| services.invoke(request, output))
            })
        } else {
            self.0.invoke(method, &input)
        };
        decode(&reply.map_err(invalid)?)
    }
}

impl<const OBSERVE: bool> vs::Plugin for Attached<OBSERVE> {
    const OBSERVE_MEDIA: bool = OBSERVE;

    fn prepare(&mut self, stream: &vs::Stream, services: vs::Services<'_>) -> vs::Reply<vs::Plan> {
        self.send::<StreamPlan>("portable.prepare", stream, None, services)
            .map(|r| r.map(plan))
    }

    fn event(
        &mut self,
        stream: &vs::Stream,
        phase: vs::Phase,
        services: vs::Services<'_>,
    ) -> vs::Reply<()> {
        self.send("portable.event", stream, Some(phase), services)
    }

    fn invoke(&mut self, request: vs::Request<'_>, output: &mut [u8]) -> vs::Reply<usize> {
        forward(&self.0, "portable.invoke", request, output)
    }

    fn observe(&mut self, stream: &vs::Stream, media: vs::Media<'_>) -> vs::Reply<()> {
        decode(&media_callback(&self.0, "portable.observe", stream, media).map_err(invalid)?)
    }

    fn close(&mut self) -> vs::Reply<()> {
        decode(&self.0.invoke("portable.close", &[]).map_err(invalid)?)
    }
}

pub(super) struct Service<'a> {
    pub grants: &'a [Grant],
    pub peer: &'a Peer,
    pub logger: &'a Logger,
}

impl vs::Service for Service<'_> {
    fn invoke(&self, request: vs::Request<'_>, output: &mut [u8]) -> vs::Reply<usize> {
        let result = authorize(self.grants, request)
            .and_then(|()| forward(self.peer, "portable.service", request, output));
        report(self.logger, "portable.service", &result);
        result
    }
}
