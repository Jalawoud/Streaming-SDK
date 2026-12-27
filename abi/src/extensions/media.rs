//! Media stacks belong to one generation. Native frame handles stay borrowed
//! through the last hook and are never returned to a caller as owned bytes.
use super::*;
use crate::encoder::media::{decode_frame, decode_output, encode_output, invoke_frame};
use host::{
    audio::{AudioHooks, AudioPacket},
    encoder::{AccessUnit, DrainResult, EncoderFrame, EncoderHooks},
};
#[cfg(any(
    target_os = "linux",
    windows,
    target_os = "macos",
    target_os = "android"
))]
use host::{session::CaptureFrame, stream::CaptureHooks};
use providers::Provider;

pub(super) struct Media {
    audio: AudioHooks,
    encoder: EncoderHooks,
    #[cfg(any(
        target_os = "linux",
        windows,
        target_os = "macos",
        target_os = "android"
    ))]
    pub capture: CaptureHooks<CaptureFrame>,
}

fn audio_packet(data: &[u8]) -> Result<Option<AudioPacket>> {
    if data.is_empty() {
        return Ok(None);
    }
    let (number, bytes) = data
        .split_first_chunk::<8>()
        .filter(|(_, b)| !b.is_empty())
        .ok_or_else(|| Error::invalid("expected a sequence number and nonempty audio packet"))?;
    Ok(Some(AudioPacket {
        sequence: u64::from_le_bytes(*number),
        data: bytes.to_vec(),
    }))
}
fn audio_bytes(packet: Option<AudioPacket>) -> Vec<u8> {
    let Some(p) = packet else { return vec![] };
    let mut buf = p.sequence.to_le_bytes().to_vec();
    buf.extend_from_slice(&p.data);
    buf
}

// The stream interface can deliver multiple access units per call.
fn units(mut bytes: &[u8]) -> Result<Option<Vec<AccessUnit>>> {
    if bytes.is_empty() {
        return Ok(None);
    }
    let mut result = Vec::new();
    while !bytes.is_empty() {
        let (n, body) = bytes
            .split_first_chunk::<4>()
            .ok_or_else(|| Error::invalid("truncated output length"))?;
        let (unit, tail) = body
            .split_at_checked(u32::from_le_bytes(*n) as usize)
            .ok_or_else(|| Error::invalid("truncated access unit"))?;
        let DrainResult::Output(output) = decode_output(unit).map_err(Error::failed)? else {
            return Err(Error::invalid("expected an output access unit"));
        };
        result.push(output);
        bytes = tail;
    }
    Ok(Some(result))
}
fn encode_units(output: Option<Vec<AccessUnit>>) -> Result<Vec<u8>> {
    let mut result = Vec::new();
    for unit in output.into_iter().flatten() {
        let packet = encode_output(Ok(DrainResult::Output(unit)))?;
        let length = u32::try_from(packet.len()).map_err(Error::failed)?;
        result.extend_from_slice(&length.to_le_bytes());
        result.extend_from_slice(&packet)
    }
    Ok(result)
}

#[cfg(target_os = "linux")]
fn capture_frame(frame: EncoderFrame) -> Result<CaptureFrame> {
    match frame {
        EncoderFrame::DmaBuf(owned) => Ok(owned),
        _ => Err(Error::invalid("Linux capture requires DMA-BUF")),
    }
}
#[cfg(any(windows, target_os = "macos", target_os = "android"))]
fn capture_frame(frame: EncoderFrame) -> Result<CaptureFrame> {
    Ok(frame)
}
#[cfg(target_os = "linux")]
fn as_encoder(frame: CaptureFrame) -> EncoderFrame {
    EncoderFrame::DmaBuf(frame)
}
#[cfg(any(windows, target_os = "macos", target_os = "android"))]
fn as_encoder(frame: CaptureFrame) -> EncoderFrame {
    frame
}

struct Factory(Callback);
impl StreamHooks for Factory {
    fn audio(&self, stream: &StreamInfo, context: &ProviderContext, hooks: &mut AudioHooks) {
        if !self.0.open_provider("audio", stream, context) {
            return;
        }
        let method = format!("extensions.audio/{}", self.0.name);
        let peer = self.0.peer.clone();
        hooks.push_named(&self.0.name, move |wait, next, _| {
            let Some(mut packet) = next.call(wait)? else {
                return Ok(None);
            };
            let output = peer
                .invoke_borrowed(
                    &method,
                    &[packet.sequence.to_le_bytes().as_slice(), &packet.data].concat(),
                    &[View::bytes("opus", &packet.data)],
                )
                .map_err(std::io::Error::other)?;
            if !output.is_empty() {
                packet.data = output
            }
            Ok(Some(packet))
        });
    }
    fn encoder(&self, stream: &StreamInfo, context: &ProviderContext, hooks: &mut EncoderHooks) {
        if !self.0.open_provider("encoder", stream, context) {
            return;
        }
        let before = format!("extensions.encoder/{}", self.0.name);
        let after = format!("extensions.encoded/{}", self.0.name);
        let peer = self.0.peer.clone();
        hooks.push_named(&self.0.name, move |frame, next, _| {
            let transformed = invoke_frame(&peer, &before, &frame)?;
            let frame = if transformed.is_empty() {
                frame
            } else {
                decode_frame(&transformed)?
            };
            let data = encode_units(next.call(frame)?)?;
            let result = peer.invoke(&after, &data)?;
            Ok(units(if result.is_empty() { &data } else { &result })?)
        })
    }
    #[cfg(any(
        target_os = "linux",
        windows,
        target_os = "macos",
        target_os = "android"
    ))]
    fn capture(
        &self,
        stream: &StreamInfo,
        context: &ProviderContext,
        hooks: &mut CaptureHooks<CaptureFrame>,
    ) {
        if !self.0.open_provider("capture", stream, context) {
            return;
        }
        let method = format!("extensions.capture/{}", self.0.name);
        let peer = self.0.peer.clone();
        hooks.push_named(&self.0.name, move |(), next, _| {
            let Some(frame) = next.call(())? else {
                return Ok(None);
            };
            let frame = as_encoder(frame);
            let reply = invoke_frame(&peer, &method, &frame)?;
            let out = if reply.is_empty() {
                frame
            } else {
                decode_frame(&reply)?
            };
            Ok(Some(capture_frame(out)?))
        })
    }
}
pub(super) fn register(registry: &mut Extensions, cb: Callback) {
    registry.add_stream_hooks(Factory(cb))
}

impl Media {
    pub(super) fn new(
        bindings: &Bindings,
        context: &ProviderContext,
        selected: Option<Provider>,
    ) -> Self {
        Self {
            audio: if selected.is_none_or(|provider| provider == Provider::Audio) {
                bindings.audio(context)
            } else {
                Default::default()
            },
            encoder: if selected.is_none_or(|provider| provider == Provider::Encoder) {
                bindings.encoder(context)
            } else {
                Default::default()
            },
            #[cfg(any(
                target_os = "linux",
                windows,
                target_os = "macos",
                target_os = "android"
            ))]
            capture: if selected.is_none_or(|provider| provider == Provider::Capture) {
                bindings.capture(context)
            } else {
                Default::default()
            },
        }
    }
    pub(super) fn audio(&mut self, input: &[u8]) -> Result<Vec<u8>> {
        let mut packet = audio_packet(input)?;
        let mut d = Decision::default();
        let result = self.audio.run(
            Duration::ZERO,
            &mut d,
            |v| v.as_ref().ok().map(Option::is_some),
            |_, inner| inner.fulfill(Ok(packet.take())),
        )?;
        d.check_result(true).map_err(Error::failed)?;
        Ok(audio_bytes(result))
    }
    pub(super) fn encoder(&mut self, peer: &Peer, input: &[u8]) -> Result<Vec<u8>> {
        let frame = decode_frame(input)?;
        let mut d = Decision::default();
        let result = self
            .encoder
            .run(
                frame,
                &mut d,
                |v| v.as_ref().ok().map(Option::is_some),
                |frame, inner| {
                    let data = invoke_frame(peer, "extensions.encode", &frame)?;
                    inner.fulfill(Ok(units(&data)?))
                },
            )
            .map_err(Error::failed)?;
        d.check_result(true).map_err(Error::failed)?;
        encode_units(result)
    }
    #[cfg(any(
        target_os = "linux",
        windows,
        target_os = "macos",
        target_os = "android"
    ))]
    pub(super) fn capture(&mut self, peer: &Peer, input: &[u8]) -> Result<Vec<u8>> {
        let mut d = Decision::default();
        let result = self
            .capture
            .run(
                (),
                &mut d,
                |v| v.as_ref().ok().map(Option::is_some),
                |(), inner| {
                    // Run acquisition inside the stack so observers bracket the actual operation.
                    let reply = peer.invoke("extensions.acquire", input)?;
                    let frame = if reply.is_empty() {
                        None
                    } else {
                        Some(capture_frame(decode_frame(&reply)?)?)
                    };
                    inner.fulfill(Ok(frame))
                },
            )
            .map_err(Error::failed)?;
        d.check_result(true).map_err(Error::failed)?;
        let delivered = result.is_some();
        if let Some(frame) = result {
            invoke_frame(peer, "extensions.deliver", &as_encoder(frame))?;
        }
        json(delivered)
    }
}
