//! Audio and data sinks. The native loader size-checks each role extension.
//! Only the selected claim receives the borrowed view, including wrappers.
use super::*;
use std::ffi::{CStr, CString};
use streaming_client_plugins::native::{extra::{AudioMetrics, DataView}, hooks::Clock};

// Match the stream provider's submit window. A logical record can span
// arbitrarily many calls without allocating its advertised size.
const MIB: usize = 1024 * 1024;

#[derive(Default, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
#[repr(u32)]
enum Event {
    #[default]
    Chunk = 0,
    Begin = 1,
    End = 2,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Header {
    encoding: String,
    event: Event,
    channels: Option<u32>,
    rate: Option<u32>,
    speaker_mask: u64,
    frame_bytes: Option<usize>,
    record_bytes: Option<u64>,
    offset: u64,
    descriptor: Option<serde_json::Value>,
}

impl Header {
    fn split(input: &[u8]) -> Result<(Self, &[u8])> {
        let sep = input
            .iter()
            .take(8 * MIB + 1)
            .position(|b| *b == b'\n')
            .ok_or_else(|| Error::invalid("missing or oversized output header"))?;
        Ok((parse(&input[..sep])?, &input[sep + 1..]))
    }

    fn submit(self, media: &Media, encoding: &CStr, bytes: &[u8]) -> Result<Vec<u8>> {
        let audio = media.slot == Slot::Audio;
        let channels = self.channels.unwrap_or(media.channels as u32);
        let rate = self.rate.unwrap_or(media.rate);
        let pcm = encoding == c"pcm_s16le" || encoding == c"pcm_s16be";
        let minimum = if audio && pcm {
            media
                .channels
                .checked_mul(size_of::<i16>())
                .ok_or_else(|| Error::invalid("PCM stride overflow"))?
        } else {
            0
        };
        let stride = self.frame_bytes.unwrap_or(minimum);
        let total = self.record_bytes.unwrap_or(bytes.len() as u64);
        if bytes.len() > 16 * MIB
            || self.offset > total
            || bytes.len() as u64 > total - self.offset
            || (self.event != Event::Chunk && total != 0)
            || (stride != 0 && !total.is_multiple_of(stride as u64))
            || (self.speaker_mask != 0 && self.speaker_mask.count_ones() != channels)
            || (audio
                && (channels as usize != media.channels
                    || rate != media.rate
                    || stride == 0
                    || stride < minimum))
        {
            return Err(Error::invalid("invalid output layout or record range"));
        }
        let descriptor = match self.descriptor {
            Some(serde_json::Value::String(s)) => {
                // Preserve the producer's original JSON bytes and whitespace.
                parse::<serde::de::IgnoredAny>(s.as_bytes())?;
                s.into_bytes()
            }
            Some(value) => json(value)?,
            None => Vec::new(),
        };
        if descriptor.len() > MIB {
            return Err(Error::invalid("output descriptor exceeds 1 MiB"));
        }
        let index = media.selected_output()?;
        let (api, ctx) = media.session.get(index).ok_or_else(Error::unsupported)?;
        let extensions = media
            .session
            .extensions(index)
            .ok_or_else(Error::unsupported)?;
        let code = if let Some(submit) = extensions.extra.submit {
            let view = DataView {
                size: size_of::<DataView>() as u32,
                encoding: encoding.as_ptr(),
                channels,
                rate,
                speaker_mask: self.speaker_mask,
                frame_bytes: stride,
                data: bytes.as_ptr(),
                bytes: bytes.len(),
                record_bytes: total,
                offset: self.offset,
                event: self.event as u32,
                descriptor: if descriptor.is_empty() {
                    std::ptr::null()
                } else {
                    descriptor.as_ptr()
                },
                descriptor_bytes: descriptor.len(),
            };
            // SAFETY: Session owns the enabled provider and context. All
            // view storage lives through this synchronous call.
            unsafe { submit(ctx, &view) }
        } else {
            // The original output only accepts complete signed PCM frames.
            if !audio
                || !pcm
                || stride != minimum
                || self.offset != 0
                || bytes.len() as u64 != total
            {
                return Err(Error::unsupported());
            }
            if self.event != Event::Chunk {
                return json(true);
            }
            if bytes.is_empty() {
                return Err(Error::invalid("empty PCM block"));
            }
            let frames = u32::try_from(bytes.len() / stride).map_err(Error::invalid)?;
            let decode = if encoding == c"pcm_s16le" {
                i16::from_le_bytes
            } else {
                i16::from_be_bytes
            };
            let samples: Vec<_> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(decode)
                .collect();
            // SAFETY: the session owns this live base table and its context.
            let submit = unsafe { (*api).audio }.ok_or_else(Error::unsupported)?;
            // SAFETY: the initialized, aligned sample array holds exactly
            // frames * negotiated channels native-endian samples.
            unsafe { submit(ctx, samples.as_ptr(), frames) }
        };
        match code {
            0 => json(true),
            1 => json(false),
            _ if audio => Err(Error::failed("audio provider failed")),
            _ => Err(Error::failed("data provider failed")),
        }
    }
}

impl Media {
    fn selected_output(&self) -> Result<usize> {
        self.session
            .claim(self.slot.layout().0, 0)
            .ok_or_else(|| Error::failed("missing provider"))
    }

    pub(super) fn outputs(
        &mut self,
        method: &str,
        input: &[u8],
        _peer: Option<&Peer>,
    ) -> Result<Vec<u8>> {
        match (self.slot, method) {
            (Slot::Audio, "media.audio.capabilities") | (Slot::Data, "media.data.capabilities") => {
                let index = self.selected_output()?;
                let ext = self
                    .session
                    .extensions(index)
                    .ok_or_else(Error::unsupported)?;
                // SAFETY: this enabled session retains the validated base table.
                let legacy_audio =
                    self.slot == Slot::Audio && unsafe { (*ext.table).audio.is_some() };
                let mut capabilities = obj!({
                    "index":index,
                    "legacy_audio":legacy_audio,
                    "clock":ext.extra.audio.is_some(),
                    "submit":ext.extra.submit.is_some(),
                    "feedback":ext.local_feedback.is_some()
                });
                if self.slot == Slot::Audio && ext.extra.metrics.is_some() {
                    capabilities["metrics"] = true.into();
                }
                json(capabilities)
            }
            (Slot::Audio, "media.audio.metrics") => {
                let index = self.selected_output()?;
                let ext = self.session.extensions(index).ok_or_else(Error::unsupported)?;
                let Some(read) = ext.extra.metrics else { return json(()) };
                let (_, ctx) = self.session.get(index).ok_or_else(Error::unsupported)?;
                let mut sample = AudioMetrics::default();
                // SAFETY: the loader checked the complete callback table.
                let got = unsafe { read(ctx, &mut sample) };
                json((got == 1 && sample.valid()).then_some(sample))
            }
            (Slot::Audio, "media.audio.clock") => {
                let now = parse::<u64>(input)?;
                let index = self.selected_output()?;
                let ext = self
                    .session
                    .extensions(index)
                    .ok_or_else(Error::unsupported)?;
                let Some(read) = ext.extra.audio else {
                    return json(());
                };
                let (_, ctx) = self.session.get(index).ok_or_else(Error::unsupported)?;
                let mut sample = Clock::default();
                // SAFETY: Session owns the validated V2 callback and context.
                // The sample is exclusively borrowed until the callback returns.
                if unsafe { read(ctx, now, &mut sample) } != 1
                    || sample.rate == 0
                    || !(1..=now).contains(&sample.time_us)
                {
                    return json(());
                }
                json(obj!({"position":sample.position, "time_us":sample.time_us,
                    "rate":sample.rate, "discontinuity":sample.discontinuity}))
            }
            (Slot::Audio, "media.audio") => {
                if input.is_empty() {
                    return Err(Error::invalid("invalid interleaved PCM"));
                }
                Header::default().submit(self, c"pcm_s16le", input)
            }
            (Slot::Audio, "media.audio.submit") | (Slot::Data, "media.data.submit") => {
                let (mut header, bytes) = Header::split(input)?;
                if header.encoding.is_empty()
                    || !header.encoding.bytes().all(|c| c.is_ascii_graphic())
                {
                    return Err(Error::invalid("invalid output encoding"));
                }
                let encoding =
                    CString::new(std::mem::take(&mut header.encoding)).map_err(Error::invalid)?;
                header.submit(self, &encoding, bytes)
            }
            _ => Err(Error::unsupported()),
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
