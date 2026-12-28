//! CPU video-filter/1 extensions from provider_extensions.h. A schedule owns
//! one real picture. The presenter chooses which valid slots to use.
use super::*;
use streaming_client_plugins::native::{Context, extra::Layer};

#[derive(Default)]
pub(super) enum State {
    #[default]
    Idle,
    Accepted(usize),
    Pending(Schedule),
}

pub(super) struct Schedule {
    index: usize,
    start: u64,
    interval: u32,
    offsets: Vec<u32>,
    next: usize,
    pixels: Vec<u8>,
    meta: FrameMeta,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Offer {
    index: usize,
    accepted_us: u64,
    interval_us: u32,
    capacity: Option<u32>,
}

impl State {
    pub(super) fn clear(&mut self) {
        *self = Self::Idle;
    }

    fn extra(
        &mut self,
        layer: Layer,
        ctx: Context,
        index: usize,
        slot: usize,
        now: u64,
    ) -> Result<Vec<u8>> {
        let extra = layer.extra.ok_or_else(Error::unsupported)?;
        let Self::Pending(plan) = self else {
            return Err(Error::invalid("no scheduled picture"));
        };
        if index != plan.index || slot < plan.next || slot >= plan.offsets.len() {
            return Err(Error::invalid("invalid or consumed slot"));
        }
        // The last deadline was checked when the offer was accepted.
        if now >= plan.start + u64::from(plan.interval) {
            self.clear();
            return Ok(Vec::new());
        }
        // A late caller can miss several slots at once. Retire all expired
        // slots, preserving the original index of the one currently due.
        let started = plan
            .offsets
            .partition_point(|&offset| plan.start + u64::from(offset) <= now);
        if started <= slot {
            return Err(Error::invalid("slot is not due"));
        }
        if started > slot + 1 {
            plan.next = started - 1;
            return Ok(Vec::new());
        }
        plan.next = slot + 1;
        let last = plan.next == plan.offsets.len();
        // Do not feed an earlier generated frame back into the provider.
        let mut pixels = if last {
            std::mem::take(&mut plan.pixels)
        } else {
            plan.pixels.clone()
        };
        // SAFETY: the validated live layer borrows its negotiated frame,
        // original metadata and an index within its own schedule for one call.
        let code = unsafe {
            extra(
                ctx,
                pixels.as_mut_ptr(),
                pixels.len(),
                &plan.meta,
                now,
                slot as u32,
            )
        };
        if last || !matches!(code, 0 | 1) {
            self.clear();
        }
        match code {
            0 => Ok(Vec::new()),
            1 => Ok(pixels),
            _ => Err(Error::failed("invalid layer proposal")),
        }
    }
}

impl Media {
    fn layer(&self, index: usize) -> Result<(Layer, Context)> {
        // Only the current claim owner processes the picture. Wrappers
        // dispatch to their own supported providers.
        if self.session.claim("video-filter", 0) != Some(index) {
            return Err(Error::invalid("not the active filter"));
        }
        let (_, ctx) = self
            .session
            .get(index)
            .ok_or_else(|| Error::invalid("inactive filter"))?;
        // The SDK loader checks role flags, the full V2 tail size and the
        // schedule/extra pairing before publishing these optional callbacks.
        let ext = self
            .session
            .extensions(index)
            .ok_or_else(|| Error::invalid("missing filter"))?;
        Ok((ext.extra.layer, ctx))
    }

    fn schedule_layer(&mut self, input: &[u8]) -> Result<Vec<u8>> {
        let split = input
            .iter()
            .position(|b| *b == b'\n')
            .ok_or_else(|| Error::invalid("missing layer header"))?;
        let Offer {
            index,
            accepted_us,
            interval_us,
            capacity,
        } = parse(&input[..split])?;
        let pixels = &input[split + 1..];
        self.session
            .validate_frame_len(pixels.len())
            .map_err(Error::invalid)?;
        let capacity = capacity.unwrap_or(4);
        if !(1..=4096).contains(&capacity)
            || interval_us == 0
            || accepted_us.checked_add(u64::from(interval_us)).is_none()
        {
            return Err(Error::invalid("invalid layer interval or capacity"));
        }
        let (layer, ctx) = self.layer(index)?;
        let schedule = layer.schedule.ok_or_else(Error::unsupported)?;
        if !matches!(self.layers, State::Accepted(i) if i == index) {
            return Err(Error::invalid("report an accepted real picture first"));
        }
        self.layers.clear();
        let mut offsets = vec![0; capacity as usize];
        // SAFETY: the active filter borrows current metadata and exactly
        // capacity writable offsets through this synchronous callback.
        let count =
            unsafe { schedule(ctx, &self.meta, interval_us, offsets.as_mut_ptr(), capacity) };
        if count < 0 || count as u32 > capacity {
            return Err(Error::failed("invalid layer proposal count"));
        }
        offsets.truncate(count as usize);
        if offsets.iter().any(|&t| t == 0 || t >= interval_us)
            || offsets.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return Err(Error::failed("invalid layer offsets"));
        }
        let reply = json(&offsets)?;
        if !offsets.is_empty() {
            self.layers = State::Pending(Schedule {
                index,
                start: accepted_us,
                interval: interval_us,
                offsets,
                next: 0,
                pixels: pixels.to_vec(),
                meta: self.meta,
            });
        }
        Ok(reply)
    }

    pub(super) fn layers(
        &mut self,
        method: &str,
        input: &[u8],
        _peer: Option<&Peer>,
    ) -> Result<Vec<u8>> {
        if self.slot != Slot::VideoFilter {
            return Err(Error::unsupported());
        }
        match method {
            "media.layer.capabilities" => {
                let (layer, _) = self.layer(parse(input)?)?;
                json(obj!({
                    "viewport": layer.viewport.is_some(),
                    "schedule": layer.schedule.is_some(),
                    "extra": layer.extra.is_some(),
                    "submitted": layer.submitted.is_some(),
                    "redraw": layer.redraw.is_some(),
                }))
            }
            "media.layer.viewport" => {
                let (layer, ctx) = self.layer(parse(input)?)?;
                let Some(viewport) = layer.viewport else {
                    return json(());
                };
                let mut area = [0f32, 0., 1., 1., 0., 0., 1., 1.];
                // SAFETY: StreamingViewportV1 consists of two contiguous float[4]
                // rectangles. The callback can mutate this local copy only.
                unsafe { viewport(ctx, area.as_mut_ptr().cast()) };
                if !area.as_chunks::<4>().0.iter().all(|&[x, y, w, h]| {
                    x >= 0. && y >= 0. && w > 0. && h > 0. && x + w <= 1. && y + h <= 1.
                }) {
                    return Err(Error::failed("invalid layer viewport"));
                }
                json(area)
            }
            "media.layer.redraw" => {
                let (index, now): (usize, u64) = parse(input)?;
                let (layer, ctx) = self.layer(index)?;
                let Some(redraw) = layer.redraw else {
                    return json(false);
                };
                // SAFETY: selected provider and context are live on this thread.
                match unsafe { redraw(ctx, now) } {
                    0 => json(false),
                    1 => json(true),
                    _ => Err(Error::failed("invalid layer redraw result")),
                }
            }
            "media.layer.submitted" => {
                let (index, generated, accepted): (usize, bool, bool) = parse(input)?;
                let (layer, ctx) = self.layer(index)?;
                if !generated {
                    self.layers = if accepted {
                        State::Accepted(index)
                    } else {
                        State::Idle
                    };
                }
                if let Some(submitted) = layer.submitted {
                    // SAFETY: arguments are booleans widened for StreamingVideoLayerV2.
                    unsafe { submitted(ctx, generated.into(), accepted.into()) };
                }
                json(())
            }
            "media.layer.schedule" => self.schedule_layer(input),
            "media.layer.extra" => {
                let (index, slot, now) = parse(input)?;
                let (layer, ctx) = self.layer(index)?;
                self.layers.extra(layer, ctx, index, slot, now)
            }
            "media.layer.discard" => {
                if !input.is_empty() {
                    return Err(Error::invalid("discard has no arguments"));
                }
                self.layers.clear();
                json(())
            }
            _ => Err(Error::unsupported()),
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
