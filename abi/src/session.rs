//! Session listeners use the portable dispatch table even for attached peers.
//! The caller supplies the grant set. No device or native pointer is accepted.
use crate::common::*;
use host::{
    lifecycle::ProviderScope,
    logging::{FailureAction, Logger},
    outcome::{Completion, Decision},
    session::{SessionEvent, SessionHooks, StreamInfo, StreamPlan},
};
use portable_session::{
    Listener, bindings as vs,
    export::{session_phase, stream_info},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

mod filters;
mod plans;
#[cfg(test)]
mod tests;
mod worker;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Config {
    invoke: Vec<Grant>,
    observe: Vec<Kind>,
    worker: bool,
    application: bool,
    input: bool,
    feedback: bool,
    cleanup: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    interface: String,
    major: u32,
    operation: String,
}
#[derive(Copy, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Opus,
    Video,
    Raw,
}

struct Attached {
    peer: Peer,
    cleanup: bool,
}
fn invalid(_: impl std::fmt::Display) -> vs::Error {
    vs::Error::new(
        vs::Status::Contract,
        "Session callback did not return a valid reply",
        "The host cannot rely on this result",
    )
}
impl Attached {
    fn send<T: DeserializeOwned>(&self, method: &str, request: impl Serialize) -> vs::Reply<T> {
        let raw = self
            .peer
            .invoke(method, &json(request).map_err(invalid)?)
            .map_err(invalid)?;
        let reply: Completion<std::result::Result<T, ()>> = parse(&raw).map_err(invalid)?;
        reply
            .decision
            .check_result(reply.result.is_ok())
            .map_err(invalid)?;
        let outcome = if let Some(reason) = reply.decision.explanation() {
            let diagnostic = vs::Diagnostic {
                reason: reason.reason.clone(),
                effect: reason.outcome.clone(),
                audit_id: reason.audit_id,
            };
            match reason.action {
                FailureAction::UseFallback => vs::Outcome::Fallback(diagnostic),
                FailureAction::Degrade => vs::Outcome::Degraded(diagnostic),
                FailureAction::FailOperation => {
                    return Err(vs::Error {
                        status: vs::Status::Failed,
                        diagnostic,
                    });
                }
            }
        } else {
            vs::Outcome::Fulfilled
        };
        Ok(vs::Completion {
            value: reply.result.map_err(|_| invalid("result"))?,
            outcome,
        })
    }
    fn ack(&self, method: &str, data: &[u8]) -> vs::Reply<()> {
        if !self.peer.invoke(method, data).map_err(invalid)?.is_empty() {
            return Err(invalid("acknowledgement"));
        }
        Ok(vs::Completion::fulfilled(()))
    }
}
impl vs::Plugin for Attached {
    const OBSERVE_MEDIA: bool = true;
    fn prepare(&mut self, s: &vs::Stream, _: vs::Services<'_>) -> vs::Reply<vs::Plan> {
        self.send::<StreamPlan>("session.prepare", stream_info(s))
            .map(|r| {
                r.map(|p| vs::Plan {
                    prefer_encoder: p.prefer_encoder,
                    rumble_percent: p.rumble_percent,
                    haptics_percent: p.haptics_percent,
                    stick_deadzone: p.stick_deadzone,
                    invert_left_y: p.invert_left_y,
                    invert_right_y: p.invert_right_y,
                })
            })
    }
    fn event(&mut self, s: &vs::Stream, phase: vs::Phase, _: vs::Services<'_>) -> vs::Reply<()> {
        self.send(
            "session.event",
            SessionEvent {
                stream: stream_info(s),
                phase: session_phase(phase),
            },
        )
    }
    fn invoke(&mut self, r: vs::Request<'_>, out: &mut [u8]) -> vs::Reply<usize> {
        let method = format!(
            "session.invoke/{}/{}/{}",
            r.interface_id, r.major, r.operation
        );
        let bytes = self.peer.invoke(&method, r.data).map_err(invalid)?;
        let Some(dst) = out.get_mut(..bytes.len()) else {
            return Err(vs::Error::new(
                vs::Status::Limit,
                "Reply exceeded the output capacity",
                "No partial reply is available",
            ));
        };
        dst.copy_from_slice(&bytes);
        Ok(vs::Completion::fulfilled(bytes.len()))
    }
    fn observe(&mut self, _: &vs::Stream, media: vs::Media<'_>) -> vs::Reply<()> {
        match media {
            vs::Media::Opus {
                sequence,
                timestamp_ns,
                data,
            } => self.ack(&format!("session.opus/{sequence}/{timestamp_ns}"), data),
            vs::Media::CodedVideo {
                sequence,
                timestamp_ns,
                keyframe,
                after_invalidation,
                data,
                ..
            } => self.ack(
                &format!(
                    "session.video/{sequence}/{timestamp_ns}/{}/{}",
                    u8::from(keyframe),
                    u8::from(after_invalidation)
                ),
                data,
            ),
            vs::Media::RawVideo {
                sequence,
                timestamp_ns,
                width,
                height,
                format: vs::RawFormat::Cpu(format),
                planes,
            } => {
                let mut header = format!(
                    "session.raw/{sequence}/{timestamp_ns}/{width}/{height}/{}",
                    format as u32
                );
                for plane in planes {
                    header.push_str(&format!("/{}/{}", plane.stride(), plane.data().len()));
                }
                if let [plane] = planes {
                    self.ack(&header, plane.data())
                } else {
                    self.ack(
                        &header,
                        &planes
                            .iter()
                            .flat_map(|p| p.data().iter().copied())
                            .collect::<Vec<_>>(),
                    )
                }
            }
            _ => Err(invalid("unsupported storage")),
        }
    }
    fn close(&mut self) -> vs::Reply<()> {
        if self.cleanup {
            self.ack("session.cleanup", &[])
        } else {
            Ok(vs::Completion::fulfilled(()))
        }
    }
}

struct Session {
    listener: Option<Listener>,
    scope: ProviderScope,
    config: Config,
    filters: filters::Filters,
    prepared: Option<StreamInfo>,
    retired: bool,
    app: Option<filters::Application>,
}
pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let config: Config = parse(config)?;
    let scope = ProviderScope::new(Logger::stderr("streaming.session"));
    let listener = peer
        .as_ref()
        .map(|p| {
            vs::Host::attach(Attached {
                peer: p.clone(),
                cleanup: config.cleanup,
            })
            .map(Listener::new)
        })
        .transpose()
        .map_err(Error::failed)?;
    scope.started();
    Ok(Box::new(Session {
        listener,
        scope,
        config,
        filters: filters::Filters::new(peer),
        prepared: None,
        retired: false,
        app: None,
    }))
}
fn finish<T: Serialize>(reply: Completion<host::stream::ProviderResult<T>>) -> Result<Vec<u8>> {
    reply
        .decision
        .check_result(reply.result.is_ok())
        .map_err(Error::failed)?;
    json(Completion {
        result: reply.result.map_err(|_| ()),
        decision: reply.decision,
    })
}
impl Session {
    fn listener(&mut self) -> Result<&mut Listener> {
        self.listener.as_mut().ok_or_else(Error::unsupported)
    }
    fn host(&mut self) -> Result<&mut vs::Host> {
        self.listener()?.host_mut().ok_or_else(Error::unsupported)
    }
    fn retire(&mut self) -> Result<()> {
        self.retired = true;
        let result = self.listener.take().map(|mut l| l.cleanup()).transpose();
        self.scope.finish();
        if self.app.as_ref().is_some_and(|app| app.failed()) {
            return Err(Error::failed("Application hook cleanup failed"));
        }
        result.map_err(|e| Error::failed(e.reason()))?;
        Ok(())
    }
    fn invoke(&mut self, method: &str, data: &[u8]) -> Result<Vec<u8>> {
        let grant = self
            .config
            .invoke
            .iter()
            .find(|g| method == format!("invoke/{}/{}/{}", g.interface, g.major, g.operation))
            .ok_or_else(Error::unsupported)?;
        let request = vs::Request::new(&grant.interface, grant.major, &grant.operation, data);
        let host = self
            .listener
            .as_mut()
            .and_then(Listener::host_mut)
            .ok_or_else(Error::unsupported)?;
        let mut out = vec![0; 1 << 20];
        let reply = host.invoke(request, &mut out).map_err(Error::failed)?;
        out.truncate(reply.value);
        Ok(out)
    }
    fn observe(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let info = self
            .prepared
            .ok_or_else(|| Error::invalid("prepare the stream first"))?;
        let s = portable_session::stream(&info);
        let mut parts = method.split('/');
        let kind = match parts.next() {
            Some("opus") => Kind::Opus,
            Some("video") => Kind::Video,
            Some("raw") => Kind::Raw,
            _ => return Err(Error::unsupported()),
        };
        if !self.config.observe.contains(&kind) {
            return Err(Error::unsupported());
        }
        let mut number = || {
            parts
                .next()
                .ok_or_else(|| Error::invalid("missing media header"))?
                .parse::<u64>()
                .map_err(Error::invalid)
        };
        let sequence = number()?;
        let timestamp_ns = number()?;
        let mut planes = Vec::new();
        let media = match kind {
            Kind::Opus => vs::Media::Opus {
                sequence,
                timestamp_ns,
                data: input,
            },
            Kind::Video => {
                let mut flag = || match number()? {
                    0 => Ok(false),
                    1 => Ok(true),
                    _ => Err(Error::invalid("invalid flag")),
                };
                vs::Media::CodedVideo {
                    sequence,
                    timestamp_ns,
                    codec: s.codec,
                    keyframe: flag()?,
                    after_invalidation: flag()?,
                    data: input,
                }
            }
            Kind::Raw => {
                let mut field = || u32::try_from(number()?).map_err(Error::invalid);
                let width = field()?;
                let height = field()?;
                let format = vs::RawFormat::Cpu(
                    vs::PixelFormat::try_from(field()?).map_err(Error::invalid)?,
                );
                let mut data = input;
                while !data.is_empty() && planes.len() < 4 {
                    let stride = field()?;
                    let len = field()? as usize;
                    let (bytes, rest) = data
                        .split_at_checked(len)
                        .ok_or_else(|| Error::invalid("short plane"))?;
                    planes.push(vs::Plane::cpu(bytes, stride));
                    data = rest;
                }
                if !data.is_empty() {
                    return Err(Error::invalid("unclaimed pixels"));
                }
                vs::Media::RawVideo {
                    sequence,
                    timestamp_ns,
                    width,
                    height,
                    format,
                    planes: &planes,
                }
            }
        };
        if parts.next().is_some() {
            return Err(Error::invalid("trailing media header"));
        }
        let _reply = self.host()?.observe(&s, media).map_err(Error::failed)?;
        Ok(Vec::new())
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        if !self.retired {
            let _ = self.retire();
        }
    }
}
impl Endpoint for Session {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        if self.retired {
            return Err(Error::invalid("session retired"));
        }
        let ctx = self.scope.context();
        match method {
            "publish" if self.config.worker && self.app.is_none() => self.publish(input),
            "application" if self.config.application => {
                let info: StreamInfo = parse(input)?;
                if self.app.is_some() || info.resuming {
                    return Err(Error::invalid(
                        "application attachment requires a fresh launch",
                    ));
                }
                let peer = self.filters.peer.clone().ok_or_else(Error::unsupported)?;
                let app = self.app.insert(filters::Application::new(peer));
                host::session::StreamHooks::application(app, &info, &ctx);
                if app.failed() {
                    return Err(Error::failed("application hook failed"));
                }
                Ok(Vec::new())
            }
            "prepare" => {
                self.prepared = None;
                let stream: StreamInfo = parse(input)?;
                let listener = self.listener()?;
                let reply = Completion::run(|d| listener.prepare(&stream, &ctx, d));
                if reply.result.is_ok() {
                    self.filters.install(&stream, &ctx, &self.config);
                    self.prepared = Some(stream);
                }
                finish(reply)
            }
            "event" => {
                let event: SessionEvent = parse(input)?;
                let listener = self.listener()?;
                let reply = Completion::run(|d| listener.event(&event, &ctx, d));
                if matches!(
                    event.phase,
                    host::session::Phase::Ended
                        | host::session::Phase::Aborted
                        | host::session::Phase::Paused
                ) && self.prepared.as_ref().is_some_and(|s| {
                    (s.session_id, s.generation)
                        == (event.stream.session_id, event.stream.generation)
                }) {
                    self.prepared = None;
                }
                finish(reply)
            }
            "cleanup" => {
                self.retire()?;
                Ok(Vec::new())
            }
            "input" | "feedback" if self.prepared.is_some() => self.filters.call(method, input),
            _ if method.starts_with("invoke/") => self.invoke(method, input),
            _ if method.starts_with("opus/")
                || method.starts_with("video/")
                || method.starts_with("raw/") =>
            {
                self.observe(method, input)
            }
            _ => plans::call(method, input),
        }
    }
}
