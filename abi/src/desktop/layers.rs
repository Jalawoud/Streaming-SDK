use super::*;
use host::{
    audio::{AudioPacket, AudioStream},
    lifecycle::{CleanupResult, ProviderContext},
    session::{SessionEvent, SessionHooks, StreamInfo, StreamPlan},
    stream::{GamepadFeedback, InputEvent, InputProvider},
};
use services::{
    plugin_cleanup::{warn_within, worker_logger},
    stream_layers::{AudioLayer, InputLayer, SessionLayer},
};
impl Source {
    fn worker(
        self,
        init: Option<&'static str>,
    ) -> impl FnOnce(ProviderContext) -> ProviderResult<Self> {
        move |ctx| {
            if let Some(method) = init {
                context::run_named(&self.0, method, &[], &ctx)?;
            }
            Ok(self)
        }
    }
}
impl SessionHooks for Source {
    fn prepare(
        &mut self,
        info: &StreamInfo,
        ctx: &ProviderContext,
        d: &mut Decision,
    ) -> ProviderResult<StreamPlan> {
        self.complete(
            "session.prepare",
            d,
            context::run_named(&self.0, "desktop.session.prepare", &json(info)?, ctx)
                .and_then(|b| parse(&b)),
        )
    }
    fn event(
        &mut self,
        event: &SessionEvent,
        ctx: &ProviderContext,
        d: &mut Decision,
    ) -> ProviderResult<()> {
        self.complete(
            "session.event",
            d,
            context::run_named(&self.0, "desktop.session.event", &json(event)?, ctx).map(|_| ()),
        )
    }
    fn cleanup(&mut self) -> CleanupResult {
        self.cleanup_for("desktop.session.cleanup")
    }
}
impl InputProvider for Source {
    fn apply(&mut self, event: InputEvent, d: &mut Decision) -> ProviderResult<()> {
        self.complete(
            "input.apply",
            d,
            self.0
                .invoke("desktop.input.apply", &json(event)?)
                .map(|_| ()),
        )
    }
    fn poll_feedback(&mut self, d: &mut Decision) -> ProviderResult<Vec<GamepadFeedback>> {
        self.complete(
            "input.feedback",
            d,
            self.0
                .invoke("desktop.input.feedback", &[])
                .and_then(|b| parse(&b)),
        )
    }
    fn cleanup(&mut self) -> CleanupResult {
        self.cleanup_for("desktop.input.cleanup")
    }
}
impl AudioStream for Source {
    fn next_packet(
        &mut self,
        timeout: Duration,
        d: &mut Decision,
    ) -> std::io::Result<Option<AudioPacket>> {
        let reply = self
            .0
            .invoke(
                "desktop.audio.packet",
                &(timeout.as_nanos() as u64).to_le_bytes(),
            )
            .and_then(|bytes| {
                if bytes.is_empty() {
                    return Ok(None);
                }
                let Some((s, data)) = bytes.split_first_chunk::<8>() else {
                    return Err(Error::invalid("missing packet sequence"));
                };
                if data.is_empty() {
                    return Err(Error::invalid("empty packet"));
                }
                Ok(Some(AudioPacket {
                    sequence: u64::from_le_bytes(*s),
                    data: data.to_vec(),
                }))
            });
        self.complete("audio.capture", d, reply)
            .map_err(std::io::Error::other)
    }
    fn cleanup(&mut self) -> CleanupResult {
        self.cleanup_for("desktop.audio.cleanup")
    }
}
#[derive(Default)]
pub(super) struct Layers {
    session: Option<SessionLayer>,
    input: Option<InputLayer>,
    audio: Option<AudioLayer>,
    startup: Option<startup::Startup>,
    video: frames::Video,
    cleanup_log: Option<Logger>,
}
impl Layers {
    pub(super) fn call(
        &mut self,
        source: Source,
        method: &str,
        input: &[u8],
        deadline: Instant,
    ) -> Result<Vec<u8>> {
        let remaining = || deadline.saturating_duration_since(Instant::now());
        match method {
            "cleanup.warn" | "cleanup.enqueue" => {
                let sink = || {
                    Logger::with_diagnostics(move |event| {
                        let host::logging::Diagnostic::Warning(warning) = event else {
                            return Ok(());
                        };
                        let data = json(warning).map_err(std::io::Error::other)?;
                        source
                            .0
                            .invoke("desktop.cleanup.warning", &data)
                            .map_err(std::io::Error::other)?;
                        Ok(())
                    })
                };
                if method == "cleanup.warn" {
                    let reason: String = parse(input)?;
                    warn_within(
                        &sink(),
                        reason,
                        "Provider cleanup was incomplete",
                        "The owner continues retirement",
                        remaining(),
                    );
                } else {
                    let warning: Warning = parse(input)?;
                    self.cleanup_log
                        .get_or_insert_with(|| worker_logger(&sink()))
                        .record_warning(warning)?;
                }
                json(())
            }
            "video.start" | "video.init" | "video.encode" | "video.close" => {
                self.video.call(source, method, input, deadline)
            }
            "session.init" | "session.prepare" | "session.event" => {
                let init = method == "session.init";
                if init && self.session.is_some() {
                    return Err(layer(LayerError::Busy("session")));
                }
                if self.session.is_none() {
                    self.session = Some(
                        SessionLayer::start_with_context(
                            logger(),
                            source.worker(init.then_some("desktop.session.init")),
                        )
                        .map_err(layer)?,
                    )
                }
                if init {
                    return json(());
                }
                let s = self.session.as_ref().unwrap();
                if method == "session.prepare" {
                    json(
                        s.prepare(parse(input)?, deadline)
                            .map_err(layer)?
                            .wait_timeout(remaining())
                            .map_err(layer)?,
                    )
                } else {
                    s.notify(parse(input)?)
                        .map_err(layer)?
                        .wait_timeout(remaining())
                        .map_err(layer)?;
                    json(())
                }
            }
            "input.start" => {
                if self.input.is_some() {
                    return Err(Error::invalid("input already started"));
                }
                self.input = Some(InputLayer::start(move || Ok(source)).map_err(layer)?);
                json(())
            }
            "input.init" | "input.apply" | "input.feedback" => {
                let init = method == "input.init";
                if init && self.input.is_some() {
                    return Err(layer(LayerError::Busy("input")));
                }
                if self.input.is_none() {
                    self.input = Some(
                        InputLayer::start_with_context(
                            logger(),
                            source.worker(init.then_some("desktop.input.init")),
                        )
                        .map_err(layer)?,
                    )
                }
                if init {
                    return json(());
                }
                let i = self.input.as_ref().unwrap();
                if method == "input.apply" {
                    i.submit(parse(input)?)
                        .map_err(layer)?
                        .wait_timeout(remaining())
                        .map_err(layer)?;
                    json(())
                } else {
                    json(
                        i.poll_feedback()
                            .map_err(layer)?
                            .wait_timeout(remaining())
                            .map_err(layer)?,
                    )
                }
            }
            "audio.start" => {
                if self.audio.is_some() || self.startup.is_some() {
                    return Err(layer(LayerError::Busy("audio")));
                }
                self.startup = Some(startup::Startup::start(source)?);
                json(())
            }
            "audio.cancel" | "audio.ready" => {
                let startup = self
                    .startup
                    .as_mut()
                    .ok_or_else(|| Error::invalid("no pending audio startup"))?;
                if method == "audio.cancel" {
                    startup.cancel();
                    return json(());
                }
                let Some(result) = startup.poll() else {
                    return json(false);
                };
                self.startup = None;
                self.audio = Some(result?);
                json(true)
            }
            "audio.init" | "audio.packet" => {
                let init = method == "audio.init";
                if self.startup.is_some() || init && self.audio.is_some() {
                    return Err(layer(LayerError::Busy("audio")));
                }
                if self.audio.is_none() {
                    self.audio = Some(
                        AudioLayer::start_with_context(
                            logger(),
                            source.worker(init.then_some("desktop.audio.init")),
                        )
                        .map_err(layer)?,
                    )
                }
                if init {
                    return json(());
                }
                let timeout = Duration::from_nanos(parse(input)?);
                if timeout > remaining() {
                    return Err(Error::invalid("packet timeout exceeds budget"));
                }
                let packet = self
                    .audio
                    .as_ref()
                    .unwrap()
                    .request_packet(timeout)
                    .map_err(layer)?
                    .wait_timeout(remaining())
                    .map_err(layer)?;
                let mut result = Vec::new();
                if let Some(packet) = packet {
                    result.extend_from_slice(&packet.sequence.to_le_bytes());
                    result.extend_from_slice(&packet.data);
                }
                Ok(result)
            }
            "audio.retire_async" => {
                if let Some(startup) = self.startup.as_mut() {
                    startup.cancel()
                }
                if let Some(audio) = self.audio.take() {
                    audio.retire_async()
                };
                json(())
            }
            _ => Err(Error::unsupported()),
        }
    }
}
