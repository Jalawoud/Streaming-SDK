//! Per-generation processing on the calling provider thread. An observer
//! owns a separate portable instance, is read-only and cannot veto output.
use super::*;
use crate::encoder::media;
use host::{
    audio::{AudioHooks, AudioPacket},
    encoder::{AccessUnit, Codec, DrainResult, EncoderFrame, EncoderHooks},
    lifecycle::ProviderContext,
    session::StreamHooks,
    stream::frame_observation,
};
use portable_session::media::Observers;
use std::{io, time::Duration};

#[cfg(any(
    target_os = "linux",
    windows,
    target_os = "macos",
    target_os = "android"
))]
use host::{session::CaptureFrame, stream::CaptureHooks};

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Options {
    audio: bool,
    capture: bool,
    encoder: bool,
    monitor: Vec<Kind>,
}
impl Options {
    pub(super) fn validate(&self, peer: Option<&Peer>) -> Result<()> {
        if (self.audio || self.capture || self.encoder) && peer.is_none() {
            return Err(Error::invalid("stream hooks require a trusted peer"));
        }
        if self.monitor.iter().any(|k| match k {
            Kind::Opus => !self.audio,
            Kind::Raw | Kind::Video => !self.encoder,
        }) {
            return Err(Error::invalid(
                "monitor requires the corresponding pipeline",
            ));
        }
        #[cfg(not(any(
            target_os = "linux",
            windows,
            target_os = "macos",
            target_os = "android"
        )))]
        if self.capture {
            return Err(Error::unsupported());
        }
        Ok(())
    }
}
struct Monitor(Peer);
impl vs::Plugin for Monitor {
    const OBSERVE_MEDIA: bool = true;
    fn observe(&mut self, stream: &vs::Stream, media: vs::Media<'_>) -> vs::Reply<()> {
        let reply = crate::portable::media_callback(&self.0, "session.monitor", stream, media)
            .map_err(invalid)?;
        if !reply.is_empty() {
            return Err(invalid("observer acknowledgement"));
        }
        Ok(vs::Completion::fulfilled(()))
    }
}

struct Process(Peer);
fn replace(peer: &Peer, operation: &str, frame: EncoderFrame) -> Result<EncoderFrame> {
    let packet = media::invoke_frame(peer, operation, &frame)?;
    if packet.is_empty() {
        return Ok(frame);
    }
    let changed =
        media::decode_frame(&packet).map_err(|_| Error::failed("invalid frame replacement"))?;
    if changed.sequence() != frame.sequence()
        || changed.timestamp_ns() != frame.timestamp_ns()
        || changed.dimensions() != frame.dimensions()
        || changed.kind() != frame.kind()
    {
        return Err(Error::failed(
            "stream filter changed timing, storage kind or dimensions",
        ));
    }
    Ok(changed)
}
#[cfg(target_os = "linux")]
fn captured(frame: EncoderFrame) -> Result<CaptureFrame> {
    match frame {
        EncoderFrame::DmaBuf(buffer) => Ok(buffer),
        _ => Err(Error::invalid("Linux capture requires DMA-BUF")),
    }
}
#[cfg(target_os = "linux")]
fn encoder_input(frame: CaptureFrame) -> EncoderFrame {
    EncoderFrame::DmaBuf(frame)
}
#[cfg(any(windows, target_os = "macos", target_os = "android"))]
fn captured(frame: EncoderFrame) -> Result<CaptureFrame> {
    Ok(frame)
}
#[cfg(any(windows, target_os = "macos", target_os = "android"))]
fn encoder_input(frame: CaptureFrame) -> EncoderFrame {
    frame
}

fn unit(input: &[u8], codec: Codec) -> Result<Option<AccessUnit>> {
    match media::decode_output(input).map_err(Error::failed)? {
        DrainResult::Pending => Ok(None),
        DrainResult::Output(unit)
            if unit.pyrowave.is_some() == (codec == Codec::PyroWave)
                && unit
                    .pyrowave
                    .is_none_or(|p| p.critical_bytes <= unit.bytes.len()) =>
        {
            Ok(Some(unit))
        }
        _ => Err(Error::failed("unexpected output for negotiated codec")),
    }
}
fn encode(u: AccessUnit) -> Result<Vec<u8>> {
    media::encode_output(Ok(DrainResult::Output(u)))
}
// One ordinary packet remains the common representation. A zero byte is
// never a JSON prefix, so a packed series is unambiguous without probing
// any opaque codec data.
fn units(data: &[u8], codec: Codec) -> Result<Option<Vec<AccessUnit>>> {
    let Some(mut series) = data.strip_prefix(&[0]) else {
        return Ok(unit(data, codec)?.map(|value| vec![value]));
    };
    let mut result = Vec::new();
    while !series.is_empty() {
        let (length, tail) = series
            .split_first_chunk::<4>()
            .ok_or_else(|| Error::failed("incomplete packet length"))?;
        let (packet, remaining) = tail
            .split_at_checked(u32::from_le_bytes(*length) as usize)
            .ok_or_else(|| Error::failed("incomplete coded packet"))?;
        result.push(unit(packet, codec)?.ok_or_else(|| Error::failed("expected coded output"))?);
        series = remaining;
    }
    Ok(Some(result))
}
fn encode_units(output: Option<Vec<AccessUnit>>) -> Result<Vec<u8>> {
    let Some(mut units) = output else {
        return media::encode_output(Ok(DrainResult::Pending));
    };
    if units.len() == 1 {
        return encode(units.remove(0));
    }
    let mut packed = vec![0];
    for u in units {
        let packet = encode(u)?;
        let size = u32::try_from(packet.len()).map_err(Error::failed)?;
        packed.extend_from_slice(&size.to_le_bytes());
        packed.extend_from_slice(&packet);
    }
    Ok(packed)
}
impl StreamHooks for Process {
    #[cfg(any(
        target_os = "linux",
        windows,
        target_os = "macos",
        target_os = "android"
    ))]
    fn capture(&self, _: &StreamInfo, _: &ProviderContext, hooks: &mut CaptureHooks<CaptureFrame>) {
        let peer = self.0.clone();
        hooks.push(move |(), next, _| {
            let Some(frame) = next.call(())? else {
                return Ok(None);
            };
            let changed = replace(&peer, "session.capture", encoder_input(frame))?;
            Ok(Some(captured(changed)?))
        })
    }
    fn audio(&self, _: &StreamInfo, _: &ProviderContext, hooks: &mut AudioHooks) {
        let peer = self.0.clone();
        hooks.push(move |timeout, next, _| {
            let Some(mut packet) = next.call(timeout)? else {
                return Ok(None);
            };
            let body = peer
                .invoke(&format!("session.audio/{}", packet.sequence), &packet.data)
                .map_err(io::Error::other)?;
            if !body.is_empty() {
                packet.data = body
            }
            Ok(Some(packet))
        })
    }
    fn encoder(&self, info: &StreamInfo, _: &ProviderContext, hooks: &mut EncoderHooks) {
        let peer = self.0.clone();
        let codec = info.codec;
        hooks.push(move |frame, next, _| {
            let frame = replace(&peer, "session.encoder.input", frame)?;
            let Some(units) = next.call(frame)? else {
                return Ok(None);
            };
            let mut changed = Vec::with_capacity(units.len());
            for original in units {
                let timing = (original.sequence, original.timestamp_ns);
                let bytes = encode(original)?;
                let replacement = peer.invoke("session.encoder.output", &bytes)?;
                let payload = if replacement.is_empty() {
                    &bytes
                } else {
                    &replacement
                };
                let Some(result) = unit(payload, codec)? else {
                    return Err(Error::failed("cannot discard encoded output").into());
                };
                if timing != (result.sequence, result.timestamp_ns) {
                    return Err(Error::failed("coded filter changed timing").into());
                }
                changed.push(result);
            }
            Ok(Some(changed))
        });
    }
}

#[derive(Default)]
pub(super) struct Pipeline {
    // Scope teardown stops intake, then asks each observer owner to retire.
    scope: Option<ProviderScope>,
    audio: AudioHooks,
    encoder: EncoderHooks,
    #[cfg(any(
        target_os = "linux",
        windows,
        target_os = "macos",
        target_os = "android"
    ))]
    capture: CaptureHooks<CaptureFrame>,
}
impl Drop for Pipeline {
    fn drop(&mut self) {
        if let Some(scope) = &mut self.scope {
            scope.finish()
        }
    }
}
impl Pipeline {
    pub(super) fn install(
        &mut self,
        info: &StreamInfo,
        config: &Config,
        filters: &mut filters::Filters,
    ) -> Result<()> {
        let cfg = &config.pipeline;
        if !(config.stream_context
            || config.input
            || config.feedback
            || cfg.audio
            || cfg.encoder
            || cfg.capture)
        {
            return Ok(());
        }
        let Some(peer) = filters.peer.clone() else {
            return Ok(());
        };
        let logger = Logger::stderr("streaming.session.media");
        let scope = ProviderScope::new(logger.clone());
        let ctx = scope.context();
        // Borrow the generation scope once before installing any transforms.
        // A failed setup drops the scope and unwinds even partial acquisitions.
        if config.stream_context
            && !crate::state::context::run_named(
                &peer,
                "session.stream.install",
                &json(info)?,
                &ctx,
            )?
            .is_empty()
        {
            return Err(Error::failed("stream install was not acknowledged"));
        }
        filters.install(info, &ctx, config);
        let process = Process(peer.clone());
        if cfg.audio && info.audio {
            process.audio(info, &ctx, &mut self.audio)
        }
        if cfg.encoder {
            process.encoder(info, &ctx, &mut self.encoder)
        }
        #[cfg(any(
            target_os = "linux",
            windows,
            target_os = "macos",
            target_os = "android"
        ))]
        if cfg.capture {
            process.capture(info, &ctx, &mut self.capture)
        }
        if !cfg.monitor.is_empty() {
            let owner = peer.clone();
            let mut observers = Observers::new(move || vs::Host::attach(Monitor(owner.clone())))
                .with_logger(&logger);
            if cfg.monitor.contains(&Kind::Raw) {
                observers = observers.raw_video()
            }
            if cfg.monitor.contains(&Kind::Video) {
                observers = observers.coded_video()
            }
            if cfg.monitor.contains(&Kind::Opus) {
                observers = observers.opus()
            }
            // Inner observer sees the exact transformed input and encoder
            // result. An audio observer sees the source packet before edits.
            observers.encoder(info, &ctx, &mut self.encoder);
            observers.audio(info, &ctx, &mut self.audio);
        }
        scope.started();
        self.scope = Some(scope);
        Ok(())
    }
    pub(super) fn call(
        &mut self,
        peer: &Peer,
        info: &StreamInfo,
        method: &str,
        data: &[u8],
    ) -> Result<Vec<u8>> {
        let mut decision = Decision::default();
        match method {
            "stream.audio" if !self.audio.is_empty() => {
                let (seq, bytes) = data
                    .split_first_chunk::<8>()
                    .filter(|(_, data)| !data.is_empty())
                    .ok_or_else(|| Error::invalid("expected sequence and Opus bytes"))?;
                let mut source = Some(AudioPacket {
                    sequence: u64::from_le_bytes(*seq),
                    data: bytes.to_vec(),
                });
                let packet = self.audio.run(
                    Duration::ZERO,
                    &mut decision,
                    |r| r.as_ref().ok().map(Option::is_some),
                    |_, d| d.fulfill(Ok(source.take())),
                )?;
                decision.check_result(true).map_err(Error::failed)?;
                Ok(packet
                    .ok_or_else(|| Error::failed("missing audio packet"))?
                    .data)
            }
            "stream.encoder" if !self.encoder.is_empty() => {
                let frame = media::decode_frame(data)?;
                let output = self
                    .encoder
                    .run(frame, &mut decision, frame_observation, |f, d| {
                        let answer = media::invoke_frame(peer, "session.encoder.submit", &f)?;
                        let packets = units(&answer, info.codec)?;
                        d.fulfill(Ok(packets))
                    })
                    .map_err(Error::failed)?;
                decision.check_result(true).map_err(Error::failed)?;
                encode_units(output)
            }
            #[cfg(any(
                target_os = "linux",
                windows,
                target_os = "macos",
                target_os = "android"
            ))]
            "stream.capture" if !self.capture.is_empty() => {
                let mut source = Some(captured(media::decode_frame(data)?)?);
                let frame = self
                    .capture
                    .run((), &mut decision, frame_observation, |(), d| {
                        d.fulfill(Ok(source.take()))
                    })
                    .map_err(Error::failed)?;
                decision.check_result(true).map_err(Error::failed)?;
                let frame =
                    encoder_input(frame.ok_or_else(|| Error::failed("missing captured frame"))?);
                // Borrowed images must not be returned as integers after drop.
                media::invoke_frame(peer, "session.capture.output", &frame)
            }
            _ => Err(Error::unsupported()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn packet_series_preserves_all_access_units_and_refuses_truncation() {
        let make = |seq| AccessUnit {
            sequence: seq,
            timestamp_ns: seq * 2,
            keyframe: false,
            after_reference_invalidation: false,
            pyrowave: None,
            bytes: vec![0, 1, 2],
        };
        let mut data = encode_units(Some(vec![make(1), make(2)])).unwrap();
        let parsed = units(&data, Codec::H264).unwrap().unwrap();
        assert_eq!(
            parsed.iter().map(|u| u.sequence).collect::<Vec<_>>(),
            [1, 2]
        );
        data.pop();
        assert!(units(&data, Codec::H264).is_err());
    }
}
