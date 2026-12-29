use super::device::{self, Pins};
use super::*;
use streaming_client_plugins::native::RENDER_RGBA;
mod desktop;
mod draw;
mod layers;
mod observations;
mod outputs;
mod pads;
mod repair;
pub(super) mod stream;
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Request {
    contract: String,
    width: u32,
    height: u32,
    format: u32,
    fps: u32,
    pub(super) flags: u32,
    channels: u32,
    rate: u32,
    pub(super) window: Option<String>,
    pub(super) device: Option<String>,
    pub(super) owner: Option<String>,
    pub(super) detail: u32,
}
pub(super) struct Media {
    pub(super) stream: stream::State,
    pub(super) session: Session,
    slot: Slot,
    meta: FrameMeta,
    channels: usize,
    rate: u32,
    pad_count: usize,
    pad_tokens: [u32; 16],
    layers: layers::State,
    frame_size: usize,
    render_size: (u32, u32),
    backend: u32,
    flags: u32,
    _pins: Pins,
}
impl Request {
    pub(super) fn prepare(&self) -> Result<(Slot, DeviceOpen, Pins, usize)> {
        let r = self;
        let slot = slot(&r.contract)?;
        let mut frame_size = 0;
        let valid = match slot {
            Slot::Renderer => 7 | 16 | RENDER_RGBA,
            Slot::VideoRepair => 7 | 8,
            _ => 7,
        };
        if r.flags & !valid != 0 {
            return Err(Error::invalid("unsupported flags"));
        }
        if r.flags & RENDER_RGBA != 0
            && (r.window.is_some()
                || r.owner.is_some()
                || r.device.is_some()
                || u64::from(r.width) * u64::from(r.height) > 3840 * 2160)
        {
            return Err(Error::invalid("invalid windowless renderer target"));
        }
        match slot {
            Slot::VideoFilter
            | Slot::Decoder
            | Slot::Renderer
            | Slot::VideoDraw
            | Slot::VideoSource
            | Slot::VideoRepair => {
                if !(1..=8192).contains(&r.width)
                    || !(1..=8192).contains(&r.height)
                    || !(1..=1000).contains(&r.fps)
                    || !r.format.is_power_of_two()
                {
                    return Err(Error::invalid("invalid video parameters"));
                }
                let (w, h) = (r.width as usize, r.height as usize);
                let chroma = if r.format & 0xacc04 != 0 {
                    w * h
                } else {
                    w.div_ceil(2) * h.div_ceil(2)
                };
                frame_size = (w * h + 2 * chroma) * if r.format & 0xcaa00 != 0 { 2 } else { 1 };
            }
            Slot::Audio
                if r.channels == 0
                    || r.rate == 0
                    || (r.channels as usize).checked_mul(2).is_none() =>
            {
                return Err(Error::invalid("invalid audio layout"));
            }
            Slot::Audio
            | Slot::Desktop
            | Slot::Controllers
            | Slot::Host
            | Slot::Session
            | Slot::SessionHooks
            | Slot::Data => {}
            _ => return Err(Error::unsupported()),
        }
        let pins = Pins::new(slot, r)?;
        let args = DeviceOpen {
            base: Open {
                width: r.width,
                height: r.height,
                fps: r.fps,
                format: r.format,
                channels: r.channels,
                rate: r.rate,
                flags: r.flags,
                window: pins.window(),
                ..Default::default()
            },
            device: pins.device(),
            detail: r.detail,
        };
        Ok((slot, args, pins, frame_size))
    }
}
impl Media {
    pub(super) fn open(owner: &Native, r: Request) -> Result<Self> {
        let (slot, args, pins, frame_size) = r.prepare()?;
        owner.authorize(&r.contract)?;
        // SAFETY: the application attests to the selected package. Pinned resources
        // outlive the session and only linked callbacks can borrow the stream owner.
        let session = unsafe {
            if pins.owner().is_null() {
                owner.manager.open(slot, args)
            } else {
                owner.manager.open_for(slot, args, pins.owner())
            }
        }
        .map_err(Error::failed)?;
        Ok(Self {
            stream: Default::default(),
            session,
            slot,
            meta: FrameMeta::default(),
            channels: r.channels as usize,
            rate: r.rate,
            pad_count: 0,
            pad_tokens: [0; 16],
            layers: Default::default(),
            frame_size,
            render_size: (r.width, r.height),
            backend: r.detail,
            flags: r.flags,
            _pins: pins,
        })
    }
    pub(super) fn call(
        &mut self,
        method: &str,
        input: &[u8],
        peer: Option<&Peer>,
    ) -> Result<Vec<u8>> {
        let s = &mut self.session;
        match method {
            "media.len" => json(s.len()),
            "media.empty" => json(s.is_empty()),
            "media.borrow" => {
                let (table, ctx) = s
                    .get(parse(input)?)
                    .ok_or_else(|| Error::invalid("disabled provider or invalid index"))?;
                device::borrow(device::peer(peer)?, table, ctx, input)
            }
            "media.submit" | "media.submit_rgba" if self.slot == Slot::Renderer => {
                if (method == "media.submit_rgba") != (self.flags & RENDER_RGBA != 0) {
                    return Err(Error::invalid("renderer target mismatch"));
                }
                self.submit(input)
            }
            "media.decoder_plan" if self.slot == Slot::Decoder => {
                let (index, offered) = parse(input)?;
                json(s.decoder_plan(index, offered).map_err(Error::failed)?)
            }
            "media.effect_plan" if self.slot == Slot::VideoDraw => {
                let plan = s
                    .effect_plan(parse(input)?)
                    .ok_or_else(Error::unsupported)?;
                json(obj!({"scale": plan.scale, "deband": plan.deband, "dither": plan.dither}))
            }
            "media.layer" | "media.effect" | "media.viewport" | "media.redraw" | "media.source"
            | "media.repair" => self.draw(method, input, peer),
            "media.active" => json(
                (0..s.len())
                    .filter(|i| s.get(*i).is_some())
                    .collect::<Vec<_>>(),
            ),
            "media.claim" => {
                let (key, index): (String, usize) = parse(input)?;
                json(s.claim(&key, index))
            }
            "media.disable" => {
                let active = s.disable(parse(input)?).map_err(Error::failed)?;
                self.layers.clear();
                self.pad_count = 0;
                self.pad_tokens.fill(0);
                json(active)
            }
            "media.apply_setting" if matches!(self.slot, Slot::VideoFilter | Slot::VideoDraw) => {
                let (i, key, value): (usize, String, serde_json::Value) = parse(input)?;
                json(s.apply_setting(i, &key, &value).map_err(Error::invalid)?)
            }
            "media.reset" => {
                s.reset();
                self.layers.clear();
                self.pad_count = 0;
                self.pad_tokens.fill(0);
                self.meta = FrameMeta::default();
                json(())
            }
            "media.feedback" if matches!(self.slot, Slot::Desktop | Slot::Audio) => {
                let (i, time) = parse(input)?;
                json(
                    s.poll_local_feedback(i, time)
                        .map_err(Error::failed)?
                        .map(|f| [f.low, f.high, f.duration_ms]),
                )
            }
            "media.validate" => {
                s.validate_frame_len(parse(input)?)
                    .map_err(Error::invalid)?;
                json(())
            }
            "media.metadata" => {
                self.meta = parse::<Meta>(input)?.into();
                self.layers.clear();
                json(())
            }
            "media.filter" if self.slot == Slot::VideoFilter => {
                s.validate_frame_len(input.len()).map_err(Error::invalid)?;
                let mut bytes = input.to_vec();
                self.layers.clear();
                s.filter(&mut bytes, &self.meta).map_err(Error::failed)?;
                Ok(bytes)
            }
            key if key == "media.audio"
                || key.starts_with("media.audio.")
                || key.starts_with("media.data.") =>
            {
                self.outputs(method, input, peer)
            }
            key if key.starts_with("media.host.") || key.starts_with("media.stream.") => {
                self.stream(method, input, peer)
            }
            key if key.starts_with("media.repair.") => self.repair(method, input, peer),
            key if key.starts_with("media.hook.") => self.observations(method, input, peer),
            key if key.starts_with("media.layer.") => self.layers(method, input, peer),
            "media.send" | "media.keyframe" | "media.send_packets"
                if self.slot == Slot::Decoder =>
            {
                let (bytes, idr, packets, critical) = if method == "media.send_packets" {
                    packet_map(input)?
                } else {
                    (input, method == "media.keyframe", Vec::new(), 0)
                };
                if bytes.is_empty() || bytes.len() > 64 * 1024 * 1024 {
                    return Err(Error::invalid("invalid coded frame length"));
                }
                let (api, ctx) = self.dispatch()?;
                let send = api.send.ok_or_else(Error::unsupported)?;
                let map = if packets.is_empty() {
                    std::ptr::null()
                } else {
                    packets.as_ptr().cast()
                };
                // SAFETY: packet ranges were checked against the access unit and
                // the complete map and metadata live through this synchronous call.
                if unsafe {
                    send(
                        ctx,
                        bytes.as_ptr(),
                        bytes.len(),
                        &self.meta,
                        idr.into(),
                        map,
                        packets.len(),
                        critical,
                    )
                } != 0
                {
                    return Err(Error::failed("decoder rejected unit"));
                }
                json(())
            }
            "media.receive" if self.slot == Slot::Decoder => {
                let (api, ctx) = self.dispatch()?;
                let receive = api.receive.ok_or_else(Error::unsupported)?;
                let mut meta = FrameMeta::default();
                let mut pixels = vec![0; self.frame_size];
                // SAFETY: complete planar frame allocated according to media_provider.h.
                match unsafe { receive(ctx, pixels.as_mut_ptr(), pixels.len(), &mut meta) } {
                    0 => Ok(vec![]),
                    1 => {
                        let mut out = json(Meta::from(meta))?;
                        out.push(b'\n');
                        out.extend(pixels);
                        Ok(out)
                    }
                    _ => Err(Error::failed("decoder receive failed")),
                }
            }
            key if key == "media.controllers" || key.starts_with("media.pad.") => {
                self.pads(method, input, peer)
            }
            "media.desktop" | "media.focused" if self.slot == Slot::Desktop => {
                self.desktop(method, input)
            }
            _ => Err(Error::unsupported()),
        }
    }
    fn dispatch(
        &self,
    ) -> Result<(
        &streaming_client_plugins::native::Table,
        streaming_client_plugins::native::Context,
    )> {
        self.table(self.slot.layout().0)
    }
    fn table(
        &self,
        claim: &str,
    ) -> Result<(
        &streaming_client_plugins::native::Table,
        streaming_client_plugins::native::Context,
    )> {
        let index = self
            .session
            .claim(claim, 0)
            .ok_or_else(|| Error::failed("missing provider"))?;
        let (table, ctx) = self
            .session
            .get(index)
            .ok_or_else(|| Error::failed("provider disabled"))?;
        // SAFETY: pointer references a validated media table for the session lifetime.
        Ok((unsafe { &*table }, ctx))
    }
}
#[derive(Clone, Copy, Default, Serialize)]
#[repr(C)]
struct Controller {
    buttons: u32,
    lt: u8,
    rt: u8,
    lx: i16,
    ly: i16,
    rx: i16,
    ry: i16,
    family: u32,
}

#[repr(C)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Packet {
    size: u32,
    flags: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PacketMap {
    idr: bool,
    packets: Vec<Packet>,
    critical_packets: u32,
}
fn packet_map(input: &[u8]) -> Result<(&[u8], bool, Vec<Packet>, u32)> {
    let split = input
        .iter()
        .position(|b| *b == b'\n')
        .ok_or_else(|| Error::invalid("missing packet map"))?;
    if split > 256 * 1024 {
        return Err(Error::invalid("oversized packet map"));
    }
    let PacketMap {
        idr,
        packets,
        critical_packets,
    } = parse(&input[..split])?;
    let data = &input[split + 1..];
    if packets.len() > 4096 || critical_packets as usize > packets.len() {
        return Err(Error::invalid("invalid critical prefix or packet count"));
    }
    let mut remaining = data.len();
    for (index, packet) in packets.iter().enumerate() {
        if packet.size == 0
            || packet.size as usize > remaining
            || packet.flags > 2
            || (packet.flags == 1 && (index == 0 || index < critical_packets as usize))
        {
            return Err(Error::invalid("invalid packet length or flags"));
        }
        remaining -= packet.size as usize;
    }
    if !packets.is_empty() && remaining != 0 {
        return Err(Error::invalid("incomplete packet map"));
    }
    Ok((data, idr, packets, critical_packets))
}
