//! Controller-source callbacks. The manager checks version, size, role and
//! capability flags before exposing the optional entries in Extensions.
use super::*;
use streaming_client_plugins::native::{
    Context, Extensions,
    extra::{DataView, Details, LegacyEffect, PadSnapshot, Surface},
};
use streaming_compat::controller::HapticsPcm;

const MAX_PADS: usize = 16;
const MAX_ATTRIBUTES: usize = 256;

#[cfg(all(test, target_os = "linux"))]
mod tests;

impl Media {
    pub(super) fn pads(
        &mut self,
        method: &str,
        input: &[u8],
        _peer: Option<&Peer>,
    ) -> Result<Vec<u8>> {
        if self.slot != Slot::Controllers {
            return Err(Error::unsupported());
        }
        if method == "media.pad.count" {
            return json(self.pad_count);
        }
        if method == "media.controllers" {
            // Never reuse indices from a previous or failed poll.
            self.pad_count = 0;
            self.pad_tokens.fill(0);
            let (api, ctx) = self.dispatch()?;
            let poll = api.controllers.ok_or_else(Error::unsupported)?;
            let mut controllers = [Controller::default(); MAX_PADS];
            // SAFETY: one exclusive session call with space for 16 StreamingControllerV1s.
            let count = unsafe { poll(ctx, controllers.as_mut_ptr().cast(), MAX_PADS as u32) };
            let reports = controllers
                .get(..count as usize)
                .ok_or_else(|| Error::failed("controller poll failed"))?;
            self.pad_count = reports.len();
            return json(reports);
        }

        let index = self
            .session
            .claim(self.slot.layout().0, 0)
            .ok_or_else(|| Error::failed("missing controller provider"))?;
        let ext = self
            .session
            .extensions(index)
            .ok_or_else(|| Error::failed("controller provider disabled"))?;
        let (_, ctx) = self
            .session
            .get(index)
            .ok_or_else(|| Error::failed("controller provider disabled"))?;
        let source = Source {
            ctx,
            ext,
            count: self.pad_count,
        };
        let pad = &ext.extra.pad;
        match method {
            "media.pad.capabilities" if ext.extra.snapshots.map.is_some() => json(obj!({
                "map": true, "feedback_at": ext.extra.snapshots.feedback_at.is_some(),
            })),
            "media.pad.capabilities" => json(obj!({
                "battery": ext.battery.is_some(),
                "battery_at": pad.battery_at.is_some(),
                "details": pad.details.is_some(),
                "surface": pad.surface.is_some(),
                "attached": pad.attached.is_some(),
                "attributes": pad.attributes.is_some(),
                "feedback": pad.feedback.is_some(),
                "payload": ext.extra.payload.is_some(),
            })),
            "media.pad.map" => {
                self.pad_tokens.fill(0);
                let map = ext.extra.snapshots.map.ok_or_else(Error::unsupported)?;
                if input.len() > 16 * 1024 {
                    return Err(Error::invalid("controller snapshot too large"));
                }
                let requests: Vec<PadSnapshot> = parse(input)?;
                if requests.len() > MAX_PADS {
                    return Err(Error::invalid("too many controller snapshots"));
                }
                let mut tokens = [0; MAX_PADS];
                for item in &requests {
                    if !valid_sample(item)
                        || tokens.contains(&item.token)
                        || tokens[item.slot as usize] != 0
                    {
                        return Err(Error::invalid(
                            "invalid controller snapshot or duplicate attachment",
                        ));
                    }
                    tokens[item.slot as usize] = item.token;
                }
                let mut output = [Mapped::default(); MAX_PADS];
                // SAFETY: both arrays live through this synchronous callback
                // on the selected provider and count is checked above.
                if unsafe {
                    map(
                        ctx,
                        requests.as_ptr(),
                        output.as_mut_ptr().cast(),
                        requests.len() as u32,
                    )
                } != 0
                    || output[..requests.len()]
                        .iter()
                        .any(|pad| pad.buttons & !0x3ff3ff != 0)
                {
                    return Err(Error::failed("invalid controller mapping"));
                }
                self.pad_tokens = tokens;
                json(&output[..requests.len()])
            }
            "media.pad.feedback_at" => {
                let send = ext
                    .extra
                    .snapshots
                    .feedback_at
                    .ok_or_else(Error::unsupported)?;
                let request: FeedbackAt = parse(input)?;
                let held = self.pad_tokens.get(usize::from(request.slot));
                if request.token == 0 || held != Some(&request.token) {
                    return Err(Error::invalid("stale or unknown controller attachment"));
                }
                match request.kind {
                    0..=2 if request.duration_ms == 0 => (),
                    5 if (1..=250).contains(&request.duration_ms) => (),
                    6 if matches!(request.low, 1 | 2)
                        && request.high <= 1000
                        && request.duration_ms == 0 => {}
                    _ => return Err(Error::invalid("invalid controller effect")),
                }
                let effect = LegacyEffect {
                    kind: request.kind,
                    sequence: 0,
                    low: request.low,
                    high: request.high,
                    duration_ms: request.duration_ms,
                    bytes: 0,
                    data: [0; 960],
                };
                // SAFETY: the mapper owns the current token/slot association
                // and can only accept or suppress the proposed scalar values.
                match unsafe { send(ctx, request.token, request.slot, &effect) } {
                    0 => json(false),
                    1 => json(true),
                    _ => Err(Error::failed("invalid feedback decision")),
                }
            }
            "media.pad.attached" => json(source.attached(parse(input)?)?),
            "media.pad.battery" => json(source.battery(parse(input)?)?),
            "media.pad.details" => source.details(),
            "media.pad.surface" => source.surface(parse(input)?),
            "media.pad.attributes" => source.attributes(parse(input)?),
            "media.pad.feedback" => {
                let effect: Scalar = parse(input)?;
                match effect.kind {
                    0..=2 => (),
                    5 if (1..=250).contains(&effect.duration_ms) => (),
                    6 if matches!(effect.low, 1 | 2) => (),
                    _ => return Err(Error::invalid("invalid controller effect")),
                }
                source.feedback(effect, &[])
            }
            "media.pad.payload" => source.payload(input),
            _ => Err(Error::unsupported()),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FeedbackAt {
    slot: u8,
    token: u32,
    kind: u32,
    #[serde(default)]
    low: u16,
    #[serde(default)]
    high: u16,
    #[serde(default)]
    duration_ms: u16,
}

#[repr(C)]
#[derive(Default, Clone, Copy, Serialize)]
struct Mapped {
    buttons: u32,
    lt: u8,
    rt: u8,
    lx: i16,
    ly: i16,
    rx: i16,
    ry: i16,
}

fn valid_sample(s: &PadSnapshot) -> bool {
    s.token != 0
        && s.slot < MAX_PADS as u8
        && s.family <= 4
        && s.buttons & !0x3ff3ff == 0
        && s.capabilities & !0x17e == 0
        && (s.capabilities & 256 == 0 || (s.family == 4 && s.capabilities & 8 != 0))
        && s.battery_state <= 5
        && (s.battery_percent <= 100 || s.battery_percent == 255)
        && (s.capabilities & 64 != 0 || (s.battery_state == 0 && s.battery_percent == 0))
        && s.motion < 4
        && (0..2).all(|i| {
            valid_contacts(s.fingers[i], &s.contact[i])
                && (s.fingers[i] == 0 || s.capabilities & [8, 256][i] != 0)
                && (0..2).all(|j| s.fingers[i] & (1 << j) != 0 || s.contact[i][j] == [0.0; 3])
                && s.sensor[i].iter().all(|v| v.is_finite())
                && if s.motion & (1 << i) == 0 {
                    s.sensor[i] == [0.0; 3]
                } else {
                    s.capabilities & (16 << i) != 0
                }
        })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scalar {
    kind: u32,
    #[serde(default)]
    sequence: u32,
    #[serde(default)]
    low: u16,
    #[serde(default)]
    high: u16,
    #[serde(default)]
    duration_ms: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    kind: u32,
    #[serde(default)]
    sequence: u32,
}

struct Source<'a> {
    ctx: Context,
    ext: &'a Extensions,
    count: usize,
}

fn valid_contacts(fingers: u8, contact: &[[f32; 3]; 2]) -> bool {
    fingers < 4 && contact.iter().flatten().all(|v| (0.0..=1.0).contains(v))
}

impl Source<'_> {
    fn attached(&self, index: u8) -> Result<bool> {
        if usize::from(index) >= MAX_PADS {
            return Err(Error::invalid("invalid controller index"));
        }
        if usize::from(index) >= self.count {
            return Ok(false);
        }
        if index == 0 {
            return Ok(true);
        }
        let Some(attached) = self.ext.extra.pad.attached else {
            return Ok(false);
        };
        // SAFETY: controller-source context with an additional index from this poll.
        match unsafe { attached(self.ctx, index) } {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Error::failed("invalid controller attachment")),
        }
    }

    fn battery(&self, index: u8) -> Result<Option<(u8, u8)>> {
        if !self.attached(index)? {
            return Ok(None);
        }
        let (mut state, mut percent) = (255, 254);
        // SAFETY: both calls use an attached index, two distinct writable bytes,
        // and the same live controller context as the most recent poll.
        let code = if index == 0 {
            let Some(read) = self.ext.battery else {
                return Ok(None);
            };
            unsafe { read(self.ctx, &mut state, &mut percent) }
        } else {
            let Some(read) = self.ext.extra.pad.battery_at else {
                return Ok(None);
            };
            unsafe { read(self.ctx, index, &mut state, &mut percent) }
        };
        match code {
            0 => Ok(None),
            1 if state <= 5 && (percent <= 100 || percent == 255) => Ok(Some((state, percent))),
            _ => Err(Error::failed("invalid controller battery reading")),
        }
    }

    fn details(&self) -> Result<Vec<u8>> {
        let Some(read) = self.ext.extra.pad.details.filter(|_| self.count != 0) else {
            return json(());
        };
        let mut d = Details::default();
        // SAFETY: a polled primary and one initialized StreamingPadDetailsV2.
        match unsafe { read(self.ctx, &mut d) } {
            0 => json(()),
            1 if valid_contacts(d.fingers, &d.contact)
                && d.motion < 4
                && d.sensor.iter().flatten().all(|v| v.is_finite()) =>
            {
                json(obj!({
                    "device": d.device, "buttons": d.buttons, "capabilities": d.capabilities,
                    "fingers": d.fingers, "motion": d.motion, "contact": d.contact, "sensor": d.sensor,
                }))
            }
            _ => Err(Error::failed("invalid controller details")),
        }
    }

    fn surface(&self, index: u8) -> Result<Vec<u8>> {
        if index == 0 {
            return Err(Error::invalid("use details for the primary surface"));
        }
        let Some(read) = self.ext.extra.pad.surface.filter(|_| self.count != 0) else {
            return json(());
        };
        let mut s = Surface::default();
        // SAFETY: additional primary-controller surface with writable StreamingSurfaceV1.
        match unsafe { read(self.ctx, index, &mut s) } {
            0 => json(()),
            1 if valid_contacts(s.fingers, &s.contact) => json(obj!({
                "fingers": s.fingers, "contact": s.contact,
            })),
            _ => Err(Error::failed("invalid controller surface")),
        }
    }

    fn attributes(&self, size: usize) -> Result<Vec<u8>> {
        if self.count == 0 || !(1..=MAX_ATTRIBUTES).contains(&size) {
            return Err(Error::invalid(
                "expected a primary controller and 1..256 attribute bytes",
            ));
        }
        let read = self
            .ext
            .extra
            .pad
            .attributes
            .ok_or_else(Error::unsupported)?;
        let mut bytes = vec![0; size];
        // SAFETY: the advertised capacity is the exact allocation length, for index 0.
        if unsafe { read(self.ctx, 0, bytes.as_mut_ptr(), size as u32) } != size as i32 {
            return Err(Error::failed("invalid controller attribute length"));
        }
        Ok(bytes)
    }

    fn payload(&self, input: &[u8]) -> Result<Vec<u8>> {
        let split = input
            .iter()
            .take(1025)
            .position(|b| *b == b'\n')
            .ok_or_else(|| Error::invalid("expected controller payload header and LF"))?;
        let Payload { kind, sequence } = parse(&input[..split])?;
        let bytes = &input[split + 1..];
        let (encoding, channels, rate, frame_bytes) = match kind {
            3 if !bytes.is_empty()
                && bytes.len().is_multiple_of(HapticsPcm::FRAME_BYTES)
                && bytes.len() <= usize::from(HapticsPcm::MAX_FRAMES) * HapticsPcm::FRAME_BYTES =>
            {
                (c"pcm_s16le", 2, HapticsPcm::RATE, HapticsPcm::FRAME_BYTES)
            }
            4 if (1..=u16::MAX as usize).contains(&bytes.len()) => {
                (c"application/octet-stream", 0, 0, 0)
            }
            _ => return Err(Error::invalid("invalid controller payload kind or length")),
        };
        if let Some(payload) = self.ext.extra.payload {
            let view = DataView {
                size: size_of::<DataView>() as u32,
                encoding: encoding.as_ptr(),
                channels,
                rate,
                speaker_mask: 0,
                frame_bytes,
                data: bytes.as_ptr(),
                bytes: bytes.len(),
                record_bytes: bytes.len() as u64,
                offset: 0,
                event: 0, // STREAMING_DATA_CHUNK
                descriptor: std::ptr::null(),
                descriptor_bytes: 0,
            };
            // SAFETY: the full checked record and encoding live for this synchronous call.
            unsafe { payload(self.ctx, kind, sequence, &view) };
            json(())
        } else {
            self.feedback(
                Scalar {
                    kind,
                    sequence,
                    low: 0,
                    high: 0,
                    duration_ms: 0,
                },
                bytes,
            )
        }
    }

    fn feedback(&self, effect: Scalar, bytes: &[u8]) -> Result<Vec<u8>> {
        let dispatch = self.ext.extra.pad.feedback.ok_or_else(Error::unsupported)?;
        let mut packet = LegacyEffect {
            kind: effect.kind,
            sequence: effect.sequence,
            low: effect.low,
            high: effect.high,
            duration_ms: effect.duration_ms,
            bytes: 0,
            data: [0; 960],
        };
        let dst = packet
            .data
            .get_mut(..bytes.len())
            .ok_or_else(|| Error::invalid("legacy controller payload exceeds 960 bytes"))?;
        dst.copy_from_slice(bytes);
        packet.bytes = bytes.len() as u16;
        // SAFETY: a complete initialized StreamingFeedbackV1 borrowed for the callback only.
        unsafe { dispatch(self.ctx, &packet) };
        json(())
    }
}
