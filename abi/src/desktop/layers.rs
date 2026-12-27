use super::*;
use host::{
    audio::{AudioPacket, AudioStream},
    lifecycle::{CleanupResult, ProviderContext},
    session::{SessionEvent, SessionHooks, StreamInfo, StreamPlan},
    stream::{GamepadFeedback, InputEvent, InputProvider},
};
use services::stream_layers::{AudioLayer, InputLayer, ServiceLayer, SessionLayer};
impl SessionHooks for Source {
    fn prepare(
        &mut self,
        info: &StreamInfo,
        _: &ProviderContext,
        d: &mut Decision,
    ) -> ProviderResult<StreamPlan> {
        self.complete(
            "session.prepare",
            d,
            self.0
                .invoke("desktop.session.prepare", &json(info)?)
                .and_then(|b| parse(&b)),
        )
    }
    fn event(
        &mut self,
        event: &SessionEvent,
        _: &ProviderContext,
        d: &mut Decision,
    ) -> ProviderResult<()> {
        self.complete(
            "session.event",
            d,
            self.0
                .invoke("desktop.session.event", &json(event)?)
                .map(|_| ()),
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
    service: Option<ServiceLayer<Vec<u8>, Result<Vec<u8>>>>,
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
            "session.prepare" | "session.event" => {
                if self.session.is_none() {
                    self.session = Some(
                        SessionLayer::start_with_context(logger(), move |_| Ok(source))
                            .map_err(layer)?,
                    )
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
            "input.apply" | "input.feedback" => {
                if self.input.is_none() {
                    self.input = Some(
                        InputLayer::start_with_context(logger(), move |_| Ok(source))
                            .map_err(layer)?,
                    )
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
            "audio.packet" => {
                if self.audio.is_none() {
                    self.audio = Some(
                        AudioLayer::start_with_context(logger(), move |_| Ok(source))
                            .map_err(layer)?,
                    )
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
            "service.invoke" | "service.ready" | "service.reserve" => {
                if self.service.is_none() {
                    let peer = source.0.clone();
                    let s = ServiceLayer::start_with_context(&logger(), move |_| {
                        Ok(move |b: Vec<u8>| peer.invoke("desktop.service.invoke", &b))
                    })
                    .map_err(layer)?;
                    self.service = Some(s);
                }
                let s = self.service.as_ref().unwrap();
                match method {
                    "service.ready" => s.invoke_when_ready(input.to_vec(), deadline),
                    "service.reserve" => {
                        let invoke = s.reserve_until(deadline).map_err(layer)?;
                        if source.0.invoke("desktop.service.authorize", input)? != [1] {
                            return Err(Error::failed("service not authorized"));
                        }
                        invoke(input.to_vec())
                    }
                    _ => s.invoke(input.to_vec(), deadline),
                }
                .map_err(layer)?
            }
            "audio.retire_async" => {
                if let Some(audio) = self.audio.take() {
                    audio.retire_async()
                };
                json(())
            }
            "layers.close" => {
                *self = Self::default();
                json(())
            }
            _ => Err(Error::unsupported()),
        }
    }
}
