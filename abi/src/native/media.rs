use super::*;
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Request {
    contract: String,
    width: u32,
    height: u32,
    format: u32,
    fps: u32,
    flags: u32,
    channels: u32,
    rate: u32,
}
pub(super) struct Media {
    pub(super) session: Session,
    slot: Slot,
    meta: FrameMeta,
    channels: usize,
    frame_size: usize,
}
impl Media {
    pub(super) fn open(owner: &Native, r: Request) -> Result<Self> {
        let slot = slot(&r.contract)?;
        let mut frame_size = 0;
        if r.flags & !7 != 0 {
            return Err(Error::invalid("unsupported flags"));
        }
        match slot {
            Slot::VideoFilter | Slot::Decoder => {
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
            Slot::Audio if !(1..=8).contains(&r.channels) || !(8000..=384000).contains(&r.rate) => {
                return Err(Error::invalid("invalid audio layout"));
            }
            Slot::Audio | Slot::Desktop | Slot::Controllers => {}
            _ => return Err(Error::unsupported()),
        }
        owner.authorize(&r.contract)?;
        let args = DeviceOpen {
            base: Open {
                width: r.width,
                height: r.height,
                fps: r.fps,
                format: r.format,
                channels: r.channels,
                rate: r.rate,
                flags: r.flags,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: trusted host attests immutable package, no borrowed device or window.
        let session = unsafe { owner.manager.open(slot, args) }.map_err(Error::failed)?;
        Ok(Self {
            session,
            slot,
            meta: FrameMeta::default(),
            channels: r.channels as usize,
            frame_size,
        })
    }
    pub(super) fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let s = &mut self.session;
        match method {
            "media.active" => json(
                (0..s.len())
                    .filter(|i| s.get(*i).is_some())
                    .collect::<Vec<_>>(),
            ),
            "media.claim" => {
                let (key, index): (String, usize) = parse(input)?;
                json(s.claim(&key, index))
            }
            "media.disable" => json(s.disable(parse(input)?).map_err(Error::failed)?),
            "media.reset" => {
                s.reset();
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
                json(())
            }
            "media.filter" if self.slot == Slot::VideoFilter => {
                s.validate_frame_len(input.len()).map_err(Error::invalid)?;
                let mut bytes = input.to_vec();
                s.filter(&mut bytes, &self.meta).map_err(Error::failed)?;
                Ok(bytes)
            }
            "media.audio" if self.slot == Slot::Audio => {
                if input.is_empty()
                    || !input.len().is_multiple_of(2 * self.channels)
                    || input.len() > 16 * 1024 * 1024
                {
                    return Err(Error::invalid("invalid interleaved PCM"));
                }
                let samples: Vec<_> = input
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| i16::from_le_bytes([b[0], b[1]]))
                    .collect();
                let (api, ctx) = self.dispatch()?;
                let audio = api.audio.ok_or_else(Error::unsupported)?;
                // SAFETY: aligned, complete PCM frames, matching negotiated layout.
                match unsafe {
                    audio(
                        ctx,
                        samples.as_ptr(),
                        (samples.len() / self.channels) as u32,
                    )
                } {
                    0 => json(true),
                    1 => json(false),
                    _ => Err(Error::failed("audio provider failed")),
                }
            }
            "media.send" | "media.keyframe" if self.slot == Slot::Decoder => {
                if input.is_empty() || input.len() > 64 * 1024 * 1024 {
                    return Err(Error::invalid("invalid coded frame length"));
                }
                let (api, ctx) = self.dispatch()?;
                let send = api.send.ok_or_else(Error::unsupported)?;
                // SAFETY: coded access unit and metadata are borrowed for this synchronous call.
                if unsafe {
                    send(
                        ctx,
                        input.as_ptr(),
                        input.len(),
                        &self.meta,
                        (method == "media.keyframe").into(),
                        std::ptr::null(),
                        0,
                        0,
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
            "media.controllers" if self.slot == Slot::Controllers => {
                let (api, ctx) = self.dispatch()?;
                let poll = api.controllers.ok_or_else(Error::unsupported)?;
                let mut controllers = [Controller::default(); 16];
                // SAFETY: sixteen writable M7ControllerV1 records for one synchronous call.
                let count = unsafe { poll(ctx, controllers.as_mut_ptr().cast(), 16) };
                json(
                    controllers
                        .get(..count as usize)
                        .ok_or_else(|| Error::failed("controller poll failed"))?,
                )
            }
            "media.desktop" if self.slot == Slot::Desktop => {
                let event: Event = parse(input)?;
                if !(1..=9).contains(&event.kind)
                    || event.flags > 15
                    || event.width == 0
                    || event.height == 0
                {
                    return Err(Error::invalid("invalid desktop event"));
                }
                let claim = match event.kind {
                    1 | 2 => "input.keys",
                    3..=6 => "input.mouse",
                    _ => "input.touch",
                };
                let (api, ctx) = self.table(claim)?;
                let mut reports = [Report::default(); 32];
                let desktop = api.desktop.ok_or_else(Error::unsupported)?;
                // SAFETY: repr(C) records match desktop_provider.h. No borrowed pointers escape.
                let count = unsafe {
                    desktop(
                        ctx,
                        std::ptr::from_ref(&event).cast(),
                        reports.as_mut_ptr().cast(),
                        32,
                    )
                };
                if count == -2 {
                    return json(());
                }
                json(
                    reports
                        .get(..count as usize)
                        .ok_or_else(|| Error::failed("desktop event failed"))?,
                )
            }
            _ => Err(Error::unsupported()),
        }
    }
    fn dispatch(
        &self,
    ) -> Result<(
        &streaming_plugins::native::Table,
        streaming_plugins::native::Context,
    )> {
        self.table(self.slot.layout().0)
    }
    fn table(
        &self,
        claim: &str,
    ) -> Result<(
        &streaming_plugins::native::Table,
        streaming_plugins::native::Context,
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
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[repr(C)]
struct Event {
    kind: u32,
    flags: u32,
    modifiers: u32,
    code: u32,
    width: u32,
    height: u32,
    x: i32,
    y: i32,
    dx: i32,
    dy: i32,
    finger: i64,
}
#[derive(Clone, Copy, Default, Serialize)]
#[repr(C)]
struct Report {
    kind: u32,
    modifiers: u32,
    x: i32,
    y: i32,
}
