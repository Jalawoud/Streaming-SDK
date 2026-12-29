//! Frame views use the SDK C headers. GPU targets are never encoded in payloads.
use super::*;
use std::{ffi::c_void, ptr};
use streaming_client_plugins::native::{Context, Table};

unsafe extern "C" {
    fn streaming_draw_call(
        api: *const Table,
        ctx: Context,
        frame: *const c_void,
        len: usize,
        op: u32,
        area: *mut f32,
        flags: *mut u32,
        now: u64,
    ) -> i32;
}
#[repr(C)]
struct Render {
    base: FrameMeta,
    decoder_output_us: u64,
    rgba: *mut u8,
    bytes: usize,
    stride: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Submit {
    id: u64,
    #[serde(default)]
    overlay: u32,
    #[serde(default)]
    decoder_output_us: u64,
}
#[repr(C)]
struct Source {
    size: u32,
    width: u32,
    height: u32,
    format: u32,
    stride: u32,
    pixels: *const u8,
    view: *mut c_void,
    id: u64,
}
#[repr(C)]
struct SourceTable {
    base: Table,
    read: Option<streaming_client_plugins::native::draw::SourceFn>,
}
impl Media {
    pub(super) fn submit(&self, input: &[u8]) -> Result<Vec<u8>> {
        let pos = input
            .iter()
            .position(|x| *x == b'\n')
            .ok_or_else(|| Error::invalid("missing submit metadata"))?;
        let s: Submit = parse(&input[..pos])?;
        let pixels = &input[pos + 1..];
        if pixels.len() != self.frame_size {
            return Err(Error::invalid("incorrect renderer frame size"));
        }
        let (api, ctx) = self.dispatch()?;
        let submit = api.submit.ok_or_else(Error::unsupported)?;
        let rgba = self.flags & RENDER_RGBA != 0;
        if rgba != (api.capabilities & RENDER_RGBA != 0) {
            return Err(Error::invalid("renderer target mismatch"));
        }
        let (w, h) = self.render_size;
        let mut target = if rgba {
            if s.overlay > 1 {
                return Err(Error::invalid("invalid overlay flag"));
            }
            // The windowless layout was bounded before opening the session.
            vec![0u8; w as usize * h as usize * 4]
        } else {
            Vec::new()
        };
        let meta = Render {
            base: self.meta,
            decoder_output_us: if self.flags & api.capabilities & 16 != 0 {
                s.decoder_output_us
            } else {
                0
            },
            rgba: if rgba {
                target.as_mut_ptr()
            } else {
                ptr::null_mut()
            },
            bytes: target.len(),
            stride: if rgba { w * 4 } else { 0 },
        };
        // SAFETY: provider may read the decode-output tail only if negotiated.
        // Both it and the checked full planar frame are lent for one call.
        match unsafe {
            submit(
                ctx,
                pixels.as_ptr(),
                pixels.len(),
                ptr::from_ref(&meta).cast(),
                s.id,
                s.overlay,
            )
        } {
            0 if rgba => Ok(target),
            1 if rgba => Ok(Vec::new()),
            0 => json(true),
            1 => json(false),
            _ => Err(Error::failed("renderer rejected frame")),
        }
    }

    fn source(&self, input: &[u8], peer: Option<&Peer>) -> Result<Vec<u8>> {
        let (index, now): (usize, u64) = parse(input)?;
        let (api, ctx) = self
            .session
            .get(index)
            .ok_or_else(|| Error::invalid("invalid source index"))?;
        // SAFETY: the SDK validated this trusted provider's full source tail before open.
        let read = unsafe { &*api.cast::<SourceTable>() }
            .read
            .ok_or_else(Error::unsupported)?;
        let mut s = Source {
            size: size_of::<Source>() as u32,
            width: 0,
            height: 0,
            format: 0,
            stride: 0,
            pixels: ptr::null(),
            view: ptr::null_mut(),
            id: 0,
        };
        match unsafe { read(ctx, now, ptr::from_mut(&mut s).cast()) } {
            0 => return json(()),
            1 => (),
            _ => return Err(Error::failed("source read failed")),
        }
        if s.width == 0
            || s.height == 0
            || s.width > 16384
            || s.height > 16384
            || !matches!(s.format, 1 | 2)
        {
            return Err(Error::failed("invalid image layout"));
        }
        let mut header = json(
            obj!({"id":s.id,"width":s.width,"height":s.height,"format":s.format,"stride":s.stride,"gpu":!s.view.is_null()}),
        )?;
        if !s.view.is_null() {
            let kind = format!("draw.{}.source", device::backend(self.backend)?);
            device::peer(peer)?.invoke_borrowed(
                "native.source",
                &header,
                &[View::new("image", &kind, device::address(s.view)?, 0)],
            )?;
            return Ok(header);
        }
        if s.pixels.is_null() || s.stride < s.width * 4 || s.stride > 65536 {
            return Err(Error::failed("invalid source stride"));
        }
        header.push(b'\n');
        // SAFETY: the trusted source guarantees complete rows until next read or close.
        // Copy visible bytes only. Never read possibly uninitialized stride padding.
        for y in 0..s.height {
            let line = unsafe {
                std::slice::from_raw_parts(
                    s.pixels.add((y * s.stride) as usize),
                    s.width as usize * 4,
                )
            };
            header.extend_from_slice(line)
        }
        Ok(header)
    }
    pub(super) fn draw(
        &mut self,
        method: &str,
        input: &[u8],
        peer: Option<&Peer>,
    ) -> Result<Vec<u8>> {
        if self.slot == Slot::VideoSource && method == "media.source" {
            return self.source(input, peer);
        }
        let mut area = [0., 0., 1., 1., 0., 0., 1., 1.];
        let mut flags = 0u32;
        let mut now = 0u64;
        let mut frame = None;
        let (op, i) = match (self.slot, method) {
            (Slot::VideoDraw, "media.viewport") => {
                let (i, initial): (usize, [f32; 8]) = parse(input)?;
                area = initial;
                (0, i)
            }
            (Slot::VideoDraw, "media.redraw") => {
                let (i, t): (usize, u64) = parse(input)?;
                now = t;
                (1, i)
            }
            (Slot::VideoDraw, "media.effect" | "media.layer") => {
                let (i, name, f, a): (usize, String, u32, [f32; 4]) = parse(input)?;
                let effect = method == "media.effect";
                if effect && self.session.claim("picture.effect", 0) != Some(i) {
                    return Err(Error::invalid("provider does not own the effect claim"));
                }
                let kind = format!("draw.{}.frame", device::backend(self.backend)?);
                frame = Some(resource(&name, &kind)?);
                flags = f;
                area[..4].copy_from_slice(&a);
                (if effect { 2 } else { 3 }, i)
            }
            (Slot::VideoRepair, "media.repair") => {
                let kind = if self.flags & 8 != 0 {
                    "repair.vulkan.frame"
                } else if cfg!(windows) {
                    "repair.d3d11.frame"
                } else {
                    "repair.sdl.frame"
                };
                frame = Some(resource(&parse::<String>(input)?, kind)?);
                (
                    4,
                    self.session
                        .claim("video-repair", 0)
                        .ok_or_else(|| Error::failed("missing repair provider"))?,
                )
            }
            _ => return Err(Error::unsupported()),
        };
        let (table, ctx) = self
            .session
            .get(i)
            .ok_or_else(|| Error::invalid("missing provider"))?;
        let (p, n) = frame
            .as_ref()
            .map_or((ptr::null_mut(), 0), |r| (device::pointer(r), r.len()));
        // SAFETY: the native caller guarantees the frame's kind, alignment and nested
        // borrowed pointers. The C shim checks its prefix and table before dispatch.
        let code = unsafe {
            streaming_draw_call(table, ctx, p, n, op, area.as_mut_ptr(), &mut flags, now)
        };
        match code {
            -3 => Err(Error::unsupported()),
            -2 => Err(Error::invalid("invalid native frame")),
            0 | 1 => match op {
                0 => json(area),
                3 => json(obj!({"drawn":code==1,"flags":flags,"area":&area[..4]})),
                4 => json(obj!({"reconstructed":code==1,"rtp":flags})),
                _ => json(code == 1),
            },
            _ => {
                let covered = self.session.disable(i).map_err(Error::failed)?;
                Err(Error::failed(if covered {
                    "drawing failed, provider disabled"
                } else {
                    "drawing failed, no fallback provider"
                }))
            }
        }
    }
}
