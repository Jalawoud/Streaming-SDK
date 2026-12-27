//! Typed media operations. An explicit status byte distinguishes idle from
//! delivery of a zero-length access unit.
use super::*;
use host::lifecycle::{CleanupFailure, CleanupResult, ProviderContext};
use host::settings::Snapshot;
use host::stream::{CaptureProvider, VideoProvider};
use streaming_host_plugins::operation::{self, Builder};

type Output = Option<Bytes>;
type Media<T> = Operation<T, Output, Session>;
pub(super) enum Registered {
    Capture(Media<()>),
    Video(Media<Output>),
}
pub(super) enum Running {
    Capture(Active<'static, (), Output>),
    Video(Active<'static, Output, Output>),
}

struct Source {
    peer: Peer,
    method: String,
    close: String,
    logger: Logger,
}

impl Source {
    fn start(
        peer: Peer,
        id: &str,
        snapshot: Option<&Snapshot>,
        session: &Session,
        ctx: &ProviderContext,
    ) -> ProviderResult<Self> {
        let action = if snapshot.is_some() {
            "replace"
        } else {
            "owner"
        };
        session.start(&peer, &format!("operation.{id}.open"), snapshot, ctx)?;
        Ok(Self {
            peer,
            method: format!("operation.{id}.{action}"),
            close: format!("operation.{id}.close"),
            logger: ctx.logger().clone(),
        })
    }
    fn submit(&self, input: &[u8], d: &mut Decision) -> ProviderResult<Output> {
        let mut item = input.to_vec();
        let delivered = transform(
            &self.peer,
            &self.method,
            &mut item,
            d,
            &self.logger,
            true,
            None,
        )?;
        d.fulfill(Ok(delivered.then_some(item)))
    }
    fn stop(&self) -> CleanupResult {
        self.peer
            .invoke(&self.close, &[])
            .map(|_| ())
            .map_err(|_| CleanupFailure::new("media provider close callback failed"))
    }
}
impl CaptureProvider for Source {
    type Frame = Bytes;
    fn capture(&mut self, d: &mut Decision) -> ProviderResult<Output> {
        self.submit(&[], d)
    }
    fn cleanup(&mut self) -> CleanupResult {
        self.stop()
    }
}
impl VideoProvider<Bytes> for Source {
    type Output = Bytes;
    fn encode(&mut self, item: Bytes, d: &mut Decision) -> ProviderResult<Output> {
        self.submit(&item, d)
    }
    fn cleanup(&mut self) -> CleanupResult {
        self.stop()
    }
}

fn decorate<T: 'static>(
    builder: &mut Builder<T, Output, Session>,
    p: Plugin,
    peer: Peer,
    framed: bool,
    frame: fn(&mut T) -> Option<&mut Bytes>,
) -> Result<()> {
    let prefix = format!("operation.{}", p.id);
    if !p.before && !p.after && !p.around {
        return Err(Error::invalid("empty decorator"));
    }
    builder
        .decorate_for(
            &p.id,
            &p.title,
            p.fields,
            move |snapshot, context, session| {
                let logger = context.logger().clone();
                let around_method = format!("{prefix}.around");
                let before = format!("{prefix}.before");
                let after = format!("{prefix}.after");
                session.start(&peer, &format!("{prefix}.open"), Some(snapshot), context)?;
                let instance = Instance {
                    peer: peer.clone(),
                    close: format!("{prefix}.close"),
                };
                Ok(
                    move |item: &mut T, next: Next<'_, T, Output>, d: &mut Decision| {
                        if p.around {
                            let data = frame(item).map(std::mem::take).unwrap_or_default();
                            return around::invoke(
                                instance.peer(),
                                &around_method,
                                &data,
                                None,
                                &logger,
                                d,
                                |input| {
                                    if let Some(bytes) = frame(item) {
                                        *bytes = input.to_vec();
                                    } else if !input.is_empty() {
                                        return Err("capture takes no input".into());
                                    }
                                    next.call(item)
                                },
                            );
                        }
                        // Capture before receives no input and may still short-circuit.
                        if p.before
                            && !transform(
                                instance.peer(),
                                &before,
                                frame(item).unwrap_or(&mut Vec::new()),
                                d,
                                &logger,
                                framed,
                                None,
                            )?
                        {
                            return d.fulfill(Ok(None));
                        }
                        let mut output = next.call(item)?;
                        if p.after
                            && let Some(bytes) = &mut output
                            && !transform(instance.peer(), &after, bytes, d, &logger, framed, None)?
                        {
                            withhold(&logger, d);
                            return Ok(None);
                        }
                        Ok(output)
                    },
                )
            },
        )
        .map_err(settings)
}

impl Registered {
    pub(super) fn register(
        manager: &Manager,
        def: Definition,
        peer: Peer,
        capture: bool,
    ) -> Result<Self> {
        if def.plugins.iter().any(|p| {
            (p.replace && (p.before || p.after))
                || (p.around && (p.before || p.after || p.replace || !def.framed))
        }) {
            return Err(Error::invalid("choose replacement or decorator"));
        }
        if capture {
            let mut builder = manager.operation_for::<(), Output, Session>(&def.id, &def.title);
            builder.delivered_when(Option::is_some);
            for p in def.plugins {
                let peer = peer.clone();
                if p.replace {
                    let id = p.id.clone();
                    builder
                        .replace_for(&p.id, &p.title, p.fields, move |settings, ctx, s| {
                            Ok(operation::capture(
                                ctx,
                                Source::start(peer.clone(), &id, Some(settings), s, ctx)?,
                            ))
                        })
                        .map_err(settings)?;
                } else {
                    decorate(&mut builder, p, peer, def.framed, |_| None)?;
                }
            }
            Ok(Self::Capture(builder.register().map_err(settings)?))
        } else {
            let mut builder = manager.operation_for::<Output, Output, Session>(&def.id, &def.title);
            builder.delivered_when(Option::is_some);
            for p in def.plugins {
                let peer = peer.clone();
                if p.replace {
                    let id = p.id.clone();
                    builder
                        .replace_for(&p.id, &p.title, p.fields, move |settings, ctx, s| {
                            Ok(operation::video(
                                ctx,
                                Source::start(peer.clone(), &id, Some(settings), s, ctx)?,
                            ))
                        })
                        .map_err(settings)?;
                } else {
                    decorate(&mut builder, p, peer, def.framed, Option::as_mut)?;
                }
            }
            Ok(Self::Video(builder.register().map_err(settings)?))
        }
    }
    pub(super) fn select(&self, revision: u64, id: &str) -> Result<Bytes> {
        json(
            match self {
                Self::Capture(op) => op.select(revision, id),
                Self::Video(op) => op.select(revision, id),
            }
            .map_err(settings)?,
        )
    }
    pub(super) fn open(
        &self,
        id: &str,
        session: &Session,
        peer: Peer,
    ) -> std::result::Result<Running, operation::Failure> {
        let start = |ctx: &ProviderContext| Source::start(peer, id, None, session, ctx);
        match self {
            Self::Capture(op) => op.open_capture_for(session, start).map(Running::Capture),
            Self::Video(op) => op.open_video_for(session, start).map(Running::Video),
        }
    }
}

impl Running {
    pub(super) fn status(&self) -> Result<Bytes> {
        match self {
            Self::Capture(active) => status(active),
            Self::Video(active) => status(active),
        }
    }
    pub(super) fn submit(&mut self, input: &[u8], last: &mut Value) -> Result<Bytes> {
        let done = match self {
            Self::Capture(active) => {
                if !input.is_empty() {
                    return Err(Error::invalid("capture takes no input"));
                }
                active.call(&mut ())
            }
            Self::Video(active) => active.call(&mut Some(input.to_vec())),
        }
        .map_err(|failure| {
            *last = failure_details(&failure);
            last["delivered"] = json!(false);
            Error::failed("media operation failed; see operation.last")
        })?;
        *last = json!({"decision":done.decision,"delivered":done.result.is_some()});
        let Some(bytes) = done.result else {
            return Ok(vec![0]);
        };
        let mut reply = Vec::with_capacity(1 + bytes.len());
        reply.push(1);
        reply.extend(bytes);
        Ok(reply)
    }
}
