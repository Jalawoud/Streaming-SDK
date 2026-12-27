//! Portable v1 host and plugin operations. This domain adapts the low-level
//! portable runtime. Supervised session policy and transforms stay in session.
use crate::common::*;
use host::{
    logging::{FailureAction, Logger, Warning},
    session::{StreamInfo, StreamPlan},
};
use portable_sdk::{bindings as vs, ffi};
use portable_session::{export::stream_info, stream};
use serde::{Deserialize, Serialize};
use std::ffi::CStr;

mod media;
mod native;
mod peer;
#[cfg(test)]
mod tests;
mod wire;
use media::{Cpu, Observation};
pub(crate) use media::{Kind, NativeFrame, media_callback, observe_native};
pub(crate) use native::with_library;
use native::{Capabilities, Instance};
use peer::{Attached, Callback, Service};
pub(crate) use wire::report;
use wire::*;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    invoke: Vec<Grant>,
    services: Vec<Grant>,
    observe: Vec<Kind>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Grant {
    #[serde(deserialize_with = "identifier")]
    pub(crate) interface: String,
    #[serde(deserialize_with = "version")]
    pub(crate) major: u32,
    #[serde(deserialize_with = "identifier")]
    pub(crate) operation: String,
}

fn identifier<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    let id = String::deserialize(d)?;
    if (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
    {
        Ok(id)
    } else {
        Err(serde::de::Error::custom(
            "Invalid portable method identifier",
        ))
    }
}

fn version<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<u32, D::Error> {
    std::num::NonZeroU32::deserialize(d).map(std::num::NonZeroU32::get)
}

pub(crate) fn plan(p: StreamPlan) -> vs::Plan {
    vs::Plan {
        prefer_encoder: p.prefer_encoder,
        rumble_percent: p.rumble_percent,
        haptics_percent: p.haptics_percent,
        stick_deadzone: p.stick_deadzone,
        invert_left_y: p.invert_left_y,
        invert_right_y: p.invert_right_y,
    }
}

fn stream_plan(p: vs::Plan) -> StreamPlan {
    StreamPlan {
        prefer_encoder: p.prefer_encoder,
        rumble_percent: p.rumble_percent,
        haptics_percent: p.haptics_percent,
        stick_deadzone: p.stick_deadzone,
        invert_left_y: p.invert_left_y,
        invert_right_y: p.invert_right_y,
    }
}

pub(crate) fn authorize(
    grants: &[Grant],
    request: vs::Request<'_>,
) -> std::result::Result<(), vs::Error> {
    if grants.iter().any(|grant| {
        grant.interface == request.interface_id
            && grant.major == request.major
            && grant.operation == request.operation
    }) {
        Ok(())
    } else {
        Err(vs::Error::new(
            vs::Status::Denied,
            "No grant for this portable method and major version",
            "The operation was not dispatched",
        ))
    }
}

fn empty(input: &[u8]) -> Result<()> {
    if input.is_empty() {
        Ok(())
    } else {
        Err(Error::invalid("Expected an empty portable request"))
    }
}

struct Portable {
    instance: Option<Instance>,
    config: Config,
    peer: Option<Peer>,
    logger: Logger,
    retired: bool,
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let config: Config = parse(config)?;
    if !config.services.is_empty() && peer.is_none() {
        return Err(Error::invalid(
            "Portable service grants require a host peer",
        ));
    }
    Ok(Box::new(Portable {
        instance: None,
        config,
        peer,
        logger: Logger::stderr("streaming.portable"),
        retired: false,
    }))
}

fn respond<T: Serialize>(
    logger: &Logger,
    operation: &str,
    result: vs::Reply<T>,
) -> Result<Vec<u8>> {
    report(logger, operation, &result);
    json(Decision::from(result))
}

impl Endpoint for Portable {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "abi_version" => {
                empty(input)?;
                return json(ffi::vs_abi_version());
            }
            "status_message" => {
                let message = ffi::vs_status_message(parse(input)?);
                // SAFETY: v1 returns a static terminated string for all codes.
                return Ok(unsafe { CStr::from_ptr(message) }.to_bytes().to_vec());
            }
            "attach" | "attach_table" | "create" | "load" => return self.start(method, input),
            "close" => {
                empty(input)?;
                return json(Decision::from(self.retire()?));
            }
            _ => {}
        }
        let host = &mut self.instance.as_mut().ok_or_else(Error::unsupported)?.host;
        let logger = &self.logger;
        match method {
            "capabilities" => {
                empty(input)?;
                json(Capabilities::from(host.capabilities()))
            }
            "prepare" | "event" => {
                let callback: Callback = parse(input)?;
                let stream = stream(&callback.stream);
                let service = if callback.services {
                    if self.config.services.is_empty() {
                        return Err(Error::unsupported());
                    }
                    Some(Service {
                        grants: &self.config.services,
                        peer: self.peer.as_ref().ok_or_else(Error::unsupported)?,
                        logger,
                    })
                } else {
                    None
                };
                match (method, callback.phase) {
                    ("prepare", None) => {
                        let reply = match service {
                            Some(service) => host.prepare_with(&stream, &service),
                            None => host.prepare(&stream),
                        };
                        respond(
                            logger,
                            "portable.prepare",
                            reply.map(|r| r.map(stream_plan)),
                        )
                    }
                    ("event", Some(code)) => {
                        let phase = code.try_into().map_err(Error::invalid)?;
                        let reply = match service {
                            Some(service) => host.event_with(&stream, phase, &service),
                            None => host.event(&stream, phase),
                        };
                        respond(logger, "portable.event", reply)
                    }
                    _ => Err(Error::invalid("Only portable events require a phase")),
                }
            }
            "invoke" => invoke(input, |request, output| {
                let reply = authorize(&self.config.invoke, request)
                    .and_then(|()| host.invoke(request, output));
                report(logger, "portable.invoke", &reply);
                reply
            }),
            "observe" | "observe_native" => {
                let allowed = |kind| {
                    if self.config.observe.contains(&kind) {
                        Ok(())
                    } else {
                        Err(Error::unsupported())
                    }
                };
                let reply = if method == "observe_native" {
                    allowed(Kind::Raw)?;
                    let frame: Observation<NativeFrame> = parse(input)?;
                    observe_native(host, &stream(&frame.stream), frame.media)?
                } else {
                    let (header, bytes) = split(input)?;
                    let frame: Observation<Cpu> = parse(header)?;
                    allowed(frame.media.kind())?;
                    frame.media.observe(host, &stream(&frame.stream), bytes)?
                };
                respond(logger, "portable.observe", reply)
            }
            _ => Err(Error::unsupported()),
        }
    }
}
