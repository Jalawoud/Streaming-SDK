//! Optional sampled path for Linux library filters. The viewer owns all plane
//! sizes, timestamps, coordinates and tile offsets. No worker owns a GPU object.
use super::{Filter, Mode, Profile, Result, Socket, receive, send};
use crate::plugins::authority;
use std::{
    io::{Read, Write},
    sync::mpsc::{Receiver, SyncSender, TryRecvError},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Badge,
    Luma,
    Yuv,
}
impl Kind {
    pub(super) fn parse(value: u8) -> Result<Option<Self>> {
        match value {
            0 => Ok(None),
            1 => Ok(Some(Self::Badge)),
            2 => Ok(Some(Self::Luma)),
            3 => Ok(Some(Self::Yuv)),
            _ => Err("invalid local overlay capability".into()),
        }
    }
    fn words(self) -> usize {
        match self {
            Self::Badge => 4 + 512 * 128,
            Self::Luma | Self::Yuv => 1 + 512 * 6,
        }
    }
}

unsafe extern "C" {
    fn streaming_worker_overlay_kind() -> u8;
    fn streaming_worker_overlay(
        src: *const u8,
        bytes: usize,
        flags: u32,
        out: *mut u32,
        words: usize,
    ) -> i32;
}

fn wire_bytes(words: &mut [u32]) -> &mut [u8] {
    // SAFETY: u32 contains only initialized bytes and allows every bit pattern.
    unsafe { std::slice::from_raw_parts_mut(words.as_mut_ptr().cast(), size_of_val(words)) }
}

// Child end of the private library protocol. A declined offer switches to the
// original whole-frame filter loop on the same live instance.
pub(super) fn serve(
    socket: &mut Socket,
    frame: &mut [u8],
    mode: Mode,
    enabled: bool,
) -> Result<bool> {
    // SAFETY: the library was just opened in this restricted worker.
    let offer = unsafe { streaming_worker_overlay_kind() };
    socket.write_all(&[offer])?;
    let Some(kind) = Kind::parse(offer)? else {
        return Ok(false);
    };
    let mut selected = [0];
    socket.read_exact(&mut selected)?;
    if selected == [0] {
        return Ok(false);
    }
    if selected != [1] {
        return Err("invalid local overlay selection".into());
    }
    let src = if kind == Kind::Yuv {
        frame
    } else {
        &mut frame[..mode.pixels()]
    };
    let mut out = vec![0u32; kind.words()];
    let mut flags = [0; 4];
    while super::linux::receive_data(socket, enabled).is_ok()
        && socket.read_exact(&mut flags).is_ok()
        && socket.read_exact(src).is_ok()
    {
        let picture = u32::from_le_bytes(flags);
        if picture & !3 != 0 {
            break;
        }
        out.fill(0);
        // SAFETY: instance and both fixed-size slices are live for this call only.
        if unsafe {
            streaming_worker_overlay(
                src.as_ptr(),
                src.len(),
                picture,
                out.as_mut_ptr(),
                out.len(),
            )
        } != 0
            || socket.write_all(wire_bytes(&mut out)).is_err()
        {
            break;
        }
    }
    Ok(true)
}

// Borrowed host-mapped planes from the retired Vulkan slot. Padding between
// planes is never included in a slice or passed to a plugin.
#[repr(C)]
pub(crate) struct SamplePlane {
    data: *const u8,
    bytes: usize,
}

unsafe fn copy_input(
    planes: &[SamplePlane; 3],
    mode: Mode,
    profile: Profile,
    color: bool,
    frame: &mut [u8],
) -> bool {
    let y = mode.pixels();
    let unit = if profile.ten() { 2 } else { 1 };
    let uv = (profile.size(mode) - y * unit) / 2;
    let mut dest = frame;
    for (plane, expected) in planes
        .iter()
        .zip([y * unit, uv, uv])
        .take(if color { 3 } else { 1 })
    {
        if plane.data.is_null() || plane.bytes != expected {
            return false;
        }
        // SAFETY: display supplies three descriptors from one retired slot.
        // Only the initialized region of each requested plane is borrowed.
        let src = unsafe { std::slice::from_raw_parts(plane.data, expected) };
        if !color && profile.ten() {
            if dest.len() != y {
                return false;
            }
            for (d, s) in dest.iter_mut().zip(src.chunks_exact(2)) {
                *d = s[1];
            }
            return true;
        }
        let Some((part, rest)) = dest.split_at_mut_checked(expected) else {
            return false;
        };
        part.copy_from_slice(src);
        dest = rest;
    }
    dest.is_empty()
}

// The shader consumes R16_UNORM, but the video-filter ABI is right-aligned
// planar 10-bit. Do this work in the independent relay, never during present.
fn unorm_to_ten(frame: &mut [u8]) {
    for s in frame.chunks_exact_mut(2) {
        let raw = u32::from(u16::from_le_bytes([s[0], s[1]]));
        let code = ((raw * 1023 + 32767) / 65535) as u16;
        s.copy_from_slice(&code.to_le_bytes());
    }
}
// One process, independent relay and single recycled acquisition per local stage.
// No plugin pointers, path lookups or blocking worker I/O on the presentation thread.
struct Layer {
    color: bool,
    send: Option<SyncSender<(u32, Vec<u8>)>>,
    receive: Receiver<(Vec<u8>, Vec<Blit>)>,
    relay: Option<std::thread::JoinHandle<()>>,
    available: Option<Vec<u8>>,
    latest: Vec<Blit>,
}

#[derive(Debug, PartialEq)]
struct Blit {
    x: usize,
    y: usize,
    w: usize,
    pixels: Vec<u32>,
}

// Only checked coordinates and host-owned ARGB cross into the compositor.
// v1: one conventional badge. v2 / color: count, then x,y,w,h,ARGB,luma-ramp.
// A zero ramp is flat. The low byte is a floor and the next byte is gain.
fn blits(mode: Mode, src: &[u8], ten: bool, kind: Kind, wire: &[u32]) -> Option<Vec<Blit>> {
    let stride = mode.width as usize;
    let height = mode.height as usize;
    let unit = if ten { 2 } else { 1 };
    if src.len() != mode.pixels() * unit || wire.len() != kind.words() {
        return None;
    }
    let valid = |x: usize, y: usize, w: usize, h: usize| {
        w > 0 && h > 0 && w <= stride && h <= height && x <= stride - w && y <= height - h
    };
    if kind == Kind::Badge {
        let [x, y, w, h] = std::array::from_fn(|i| wire[i] as usize);
        if w == 0 || h == 0 {
            return Some(vec![]);
        }
        if w > 512 || h > 128 || !valid(x, y, w, h) {
            return None;
        }
        return Some(vec![Blit {
            x,
            y,
            w,
            pixels: wire[4..4 + w * h].to_vec(),
        }]);
    }
    let n = wire[0] as usize;
    if n > 512 {
        return None;
    }
    let mut result = Vec::with_capacity(n);
    let mut budget = 1_048_576usize;
    for r in wire[1..1 + 6 * n].chunks_exact(6) {
        let [x, y, w, h] = std::array::from_fn(|i| r[i] as usize);
        if !valid(x, y, w, h) || r[5] > 0xffff {
            return None;
        }
        budget = budget.checked_sub(w * h)?;
        let mut pixels = vec![r[4]; w * h];
        if r[5] != 0 {
            let floor = r[5] as u8;
            let gain = r[5] >> 8;
            for (j, row) in pixels.chunks_exact_mut(w).enumerate() {
                let start = (y + j) * stride + x;
                for (argb, p) in row
                    .iter_mut()
                    .zip(src[start * unit..(start + w) * unit].chunks_exact(unit))
                {
                    let luma = if ten {
                        (u16::from_le_bytes([p[0], p[1]]) >> 2) as u8
                    } else {
                        p[0]
                    };
                    let a = (u32::from(luma.saturating_sub(floor)) * gain).min(r[4] >> 24);
                    *argb = (a << 24) | (r[4] & 0xffffff);
                }
            }
        }
        result.push(Blit { x, y, w, pixels });
    }
    Some(result)
}

// Straight-alpha source over, including translucent fills.
fn over(top: u32, bottom: u32) -> u32 {
    let a = top >> 24;
    if a == 0 {
        return bottom;
    }
    if a == 255 || bottom >> 24 == 0 {
        return top;
    }
    let b = ((bottom >> 24) * (255 - a) + 127) / 255;
    let c = |shift: u32| {
        (((top >> shift) & 255) * a + ((bottom >> shift) & 255) * b + (a + b) / 2) / (a + b)
    };
    ((a + b) << 24) | (c(16) << 16) | (c(8) << 8) | c(0)
}

// Layout shared with present.cpp and video.frag. A host-built directory keeps
// unrelated rectangles cheap, without copying a whole 4K overlay every frame.
const ATLAS_WORDS: usize = 4 + 40960 + 8192 * 256;
fn compose<'a>(mode: Mode, layers: impl Iterator<Item = &'a Blit>, words: &mut Vec<u32>) -> bool {
    words.clear();
    let stride = (mode.width as usize).div_ceil(16);
    for blit in layers {
        if words.is_empty() {
            words.resize(1 + stride * (mode.height as usize).div_ceil(16), 0);
            words[0] = stride as u32;
        }
        for (j, row) in blit.pixels.chunks_exact(blit.w).enumerate() {
            let y = blit.y + j;
            let mut i = 0;
            while i < row.len() {
                let x = blit.x + i;
                let len = (16 - x % 16).min(row.len() - i);
                let key = 1 + (y / 16) * stride + x / 16;
                if words[key] == 0 {
                    if words.len() + 256 > ATLAS_WORDS {
                        // Never present a prefix of an over-budget composition.
                        words.clear();
                        return false;
                    }
                    words[key] = words.len() as u32;
                    words.resize(words.len() + 256, 0);
                }
                let start = words[key] as usize + (y % 16) * 16 + x % 16;
                for (dst, &p) in words[start..start + len].iter_mut().zip(&row[i..i + len]) {
                    *dst = over(p, *dst);
                }
                i += len;
            }
        }
    }
    true
}

pub(crate) struct Overlay {
    generation: u64,
    profile: Profile,
    layers: Vec<Layer>,
    mode: Mode,
    atlas: Vec<u32>,
    capacity_warning: bool,
}
impl Overlay {
    // All workers must opt in. An ordinary filter, executable worker, or
    // non-direct decoder keeps the existing full-frame path for the stack.
    pub(crate) fn select(
        mode: Mode,
        profile: Profile,
        direct: bool,
        workers: &mut Vec<Filter>,
    ) -> Result<Option<Self>> {
        let generation = authority::generation();
        for worker in workers.iter() {
            worker.active()?;
        }
        let sampled = direct && !workers.is_empty() && workers.iter().all(|f| f.sample.is_some());
        if !workers.is_empty() {
            let reason = if sampled {
                "sampled overlay (all workers opted in)"
            } else if !direct {
                "full frame (direct Vulkan route unavailable or CPU stages active)"
            } else {
                "full frame (a worker requires ordinary frames)"
            };
            eprintln!(
                "[plugins] local filter route: {reason}, {} workers",
                workers.len()
            );
        }
        workers.retain_mut(|filter| {
            if filter.sample.is_none() {
                return true;
            }
            if let Err(error) = send(
                &mut filter.socket,
                &[],
                &[u8::from(sampled)],
                Instant::now() + Duration::from_secs(1),
            ) {
                crate::incident::warn(
                    "video.filter.open",
                    "Filter route negotiation failed",
                    format!("{}: {error}", filter.owner),
                    "Continuing without this filter",
                );
                return false;
            }
            true
        });
        if workers.is_empty() {
            return Ok(None);
        }
        if !sampled {
            return Ok(None);
        }
        let mut state = Self {
            generation,
            profile,
            layers: Vec::new(),
            mode,
            atlas: Vec::new(),
            capacity_warning: false,
        };
        for filter in workers.drain(..) {
            let owner = filter.owner.clone();
            if let Err(error) = state.add(filter) {
                crate::incident::warn(
                    "video.filter.open",
                    "Filter relay unavailable",
                    format!("{owner}: {error}"),
                    "Continuing without this filter",
                );
            }
        }
        Ok((!state.layers.is_empty()).then_some(state))
    }
    pub(crate) fn wants_color(&self) -> bool {
        self.layers.iter().any(|l| l.color)
    }
    fn add(&mut self, mut filter: Filter) -> Result<()> {
        let mode = self.mode;
        let kind = filter.sample.ok_or("missing overlay capability")?;
        let color = kind == Kind::Yuv;
        let ten = color && self.profile.ten();
        let len = if color {
            self.profile.size(mode)
        } else {
            mode.pixels()
        };
        let y_bytes = mode.pixels() * if ten { 2 } else { 1 };
        eprintln!(
            "[plugins] sampled {}",
            if color { "planar YUV" } else { "luma" }
        );
        // Reuse the frame allocation; there is only one outstanding sample per relay.
        let mut available = std::mem::take(&mut filter.output);
        available.truncate(len);
        let (sender, input) = std::sync::mpsc::sync_channel::<(u32, Vec<u8>)>(1);
        let (output, replies) = std::sync::mpsc::sync_channel(1);
        let relay = std::thread::Builder::new()
            .name("overlay-relay".into())
            .spawn(move || {
                let mut wire = vec![0u32; kind.words()];
                while let Ok((flags, mut frame)) = input.recv() {
                    if ten {
                        unorm_to_ten(&mut frame);
                    }
                    let until = Instant::now() + Duration::from_millis(250);
                    let result = filter
                        .send_data(until)
                        .and_then(|()| {
                            filter.active()?;
                            send(&mut filter.socket, &flags.to_le_bytes(), &frame, until)
                        })
                        .and_then(|()| receive(&mut filter.socket, wire_bytes(&mut wire), until))
                        .and_then(|()| filter.active());
                    if let Err(e) = result {
                        eprintln!("[plugins] overlay stopped: {e}");
                        break;
                    }
                    let Some(patches) = blits(mode, &frame[..y_bytes], ten, kind, &wire) else {
                        eprintln!("[plugins] invalid overlay dropped");
                        break;
                    };
                    if Instant::now() >= until
                        || filter.active().is_err()
                        || output.try_send((frame, patches)).is_err()
                    {
                        break;
                    }
                }
            })?;
        self.layers.push(Layer {
            color,
            send: Some(sender),
            receive: replies,
            relay: Some(relay),
            available: Some(available),
            latest: vec![],
        });
        Ok(())
    }
    // Called only on the decoder owner after the retired slot's existing fence.
    pub(crate) unsafe extern "C" fn sample(
        owner: *mut std::ffi::c_void,
        src: *const SamplePlane,
        flags: u32,
        dst: *mut u32,
        capacity: usize,
    ) -> bool {
        if owner.is_null() || dst.is_null() || capacity < ATLAS_WORDS {
            return false;
        }
        // SAFETY: stable box retained until the display has closed.
        let state = unsafe { &mut *owner.cast::<Self>() };
        if state.generation != authority::generation() {
            // SAFETY: capacity was checked before borrowing the state.
            unsafe { dst.write(0) };
            return false;
        }
        let mut dirty = false;
        let mut ready = false;
        for layer in &mut state.layers {
            // Retain a healthy worker's latest layer between samples, even
            // at low frame rates. An empty reply or a failed relay clears it.
            match layer.receive.try_recv() {
                Ok((frame, patches)) => {
                    layer.available = Some(frame);
                    dirty |= layer.latest != patches;
                    layer.latest = patches;
                }
                Err(TryRecvError::Disconnected) => {
                    dirty |= !layer.latest.is_empty();
                    layer.latest.clear();
                    layer.available = None;
                    continue;
                }
                Err(TryRecvError::Empty) => {}
            }
            if !src.is_null()
                && let Some(mut frame) = layer.available.take()
            {
                // SAFETY: the presenter passes exactly three host-owned descriptors
                // valid for this call; missing legacy chroma entries are zeroed.
                let copied = unsafe {
                    copy_input(
                        &*src.cast::<[SamplePlane; 3]>(),
                        state.mode,
                        state.profile,
                        layer.color,
                        &mut frame,
                    )
                };
                if copied && let Some(tx) = &layer.send {
                    let _ = tx.try_send((if layer.color { flags } else { 0 }, frame));
                } else {
                    layer.available = Some(frame);
                }
            }
            ready |= layer.available.is_some();
        }
        if dirty {
            let complete = compose(
                state.mode,
                state.layers.iter().flat_map(|layer| &layer.latest),
                &mut state.atlas,
            );
            if !complete && !state.capacity_warning {
                crate::incident::warn(
                    "video.overlay.capacity",
                    "Sampled overlay exceeds shared tile capacity",
                    format!(
                        "{} layers exceed the {ATLAS_WORDS} word atlas",
                        state.layers.len()
                    ),
                    "Withholding the entire overlay until it fits",
                );
            }
            state.capacity_warning = !complete;
        }
        // SAFETY: the display reserves capacity words, composed by the host only.
        unsafe {
            if state.generation != authority::generation() {
                dst.write(0);
                return false;
            }
            if state.atlas.is_empty() || state.atlas.len() > capacity {
                dst.write(0);
            } else {
                std::ptr::copy_nonoverlapping(state.atlas.as_ptr(), dst, state.atlas.len());
            }
        }
        ready
    }
}
impl Drop for Layer {
    fn drop(&mut self) {
        self.send.take();
        if let Some(thread) = self.relay.take() {
            let _ = thread.join();
        }
    }
}
#[cfg(test)]
mod sampled;

#[cfg(test)]
mod overlay_tests {
    use super::*;
    #[test]
    fn mixed_workers_keep_their_own_planes_and_retained_layers() {
        use std::sync::mpsc::sync_channel;
        let mode = Mode::parse("256x256x60").unwrap();
        let profile = Profile(0x80000, true);
        let mut overlay = Overlay {
            generation: authority::generation(),
            profile,
            mode,
            layers: vec![],
            atlas: vec![],
            capacity_warning: false,
        };
        let mut peer = |color| {
            let (send, frames) = sync_channel(1);
            let (replies, receive) = sync_channel(1);
            let size = if color {
                profile.size(mode)
            } else {
                mode.pixels()
            };
            overlay.layers.push(Layer {
                color,
                send: Some(send),
                receive,
                relay: None,
                available: Some(vec![0; size]),
                latest: vec![],
            });
            (frames, replies)
        };
        let (y_frames, y_reply) = peer(false);
        let (yuv_frames, yuv_reply) = peer(true);
        let planes = [
            vec![96; 2 * mode.pixels()],
            vec![44; 2 * mode.pixels()],
            vec![166; 2 * mode.pixels()],
        ];
        let src = planes.each_ref().map(|p| SamplePlane {
            data: p.as_ptr(),
            bytes: p.len(),
        });
        let mut tiles = vec![0; ATLAS_WORDS];
        let mut poll = |input| {
            // SAFETY: all descriptors, the owner and the tile allocation stay live.
            unsafe {
                Overlay::sample(
                    std::ptr::from_mut(&mut overlay).cast(),
                    input,
                    3,
                    tiles.as_mut_ptr(),
                    tiles.len(),
                )
            };
            if tiles[0] == 0 {
                [0; 2]
            } else {
                let i = tiles[1] as usize;
                [tiles[i], tiles[i + 1]]
            }
        };
        assert_eq!(poll(src.as_ptr()), [0, 0]);
        let (flags, y) = y_frames.try_recv().unwrap();
        assert_eq!(flags, 0);
        assert_eq!(y, vec![96; mode.pixels()]);
        let (flags, yuv) = yuv_frames.try_recv().unwrap();
        assert_eq!(flags, 3);
        assert_eq!(yuv, planes.concat());
        let pixel = |x, c| Blit {
            x,
            y: 0,
            w: 1,
            pixels: vec![c],
        };
        y_reply.send((y, vec![pixel(0, 0xffff0000)])).unwrap();
        yuv_reply.send((yuv, vec![pixel(1, 0xff00ff00)])).unwrap();
        for _ in 0..4 {
            assert_eq!(poll(std::ptr::null()), [0xffff0000, 0xff00ff00]);
        }
        drop(y_reply);
        assert_eq!(poll(std::ptr::null()), [0, 0xff00ff00]);
        yuv_reply.send((vec![], vec![])).unwrap();
        assert_eq!(poll(std::ptr::null()), [0, 0]);
    }

    #[test]
    fn expired_overlay_cannot_republish_the_previous_atlas() {
        let mut overlay = Overlay {
            generation: authority::generation().wrapping_sub(1),
            profile: Profile(0x80000, true),
            mode: Mode::parse("256x256x60").unwrap(),
            layers: Vec::new(),
            atlas: vec![16, 2, 0xffff0000],
            capacity_warning: false,
        };
        let mut words = vec![42; ATLAS_WORDS];
        // SAFETY: the overlay and destination remain live through the poll.
        let ready = unsafe {
            Overlay::sample(
                std::ptr::from_mut(&mut overlay).cast(),
                std::ptr::null(),
                0,
                words.as_mut_ptr(),
                words.len(),
            )
        };
        assert!(!ready);
        assert_eq!(words[0], 0);
        assert_eq!(words[1], 42);
    }

    #[test]
    fn yuv_plane_order_depth_and_legacy_luma() {
        let m = Mode::parse("1280x800x60").unwrap();
        for code in [0x10000, 0x20000, 0x40000, 0x80000] {
            let p = Profile(code, code >= 0x40000);
            let y = m.pixels() * if p.ten() { 2 } else { 1 };
            let uv = (p.size(m) - y) / 2;
            let bytes = [vec![120; y], vec![82; uv], vec![234; uv]];
            let mut planes = bytes.each_ref().map(|v| SamplePlane {
                data: v.as_ptr(),
                bytes: v.len(),
            });
            let mut dest = vec![0; p.size(m)];
            let mut legacy = vec![0; m.pixels()];
            // SAFETY: all three descriptors borrow these live byte vectors.
            unsafe {
                assert!(copy_input(&planes, m, p, true, &mut dest));
                assert_eq!(dest, bytes.concat());
                planes[2].bytes -= 1;
                assert!(!copy_input(&planes, m, p, true, &mut dest));
                assert!(copy_input(&planes, m, p, false, &mut legacy));
                assert!(legacy.iter().all(|&y| y == 120));
            }
        }
        let mut codes: Vec<u8> = (0..=1023u32)
            .flat_map(|v| (((v * 65535 + 511) / 1023) as u16).to_le_bytes())
            .collect();
        unorm_to_ten(&mut codes);
        for (n, v) in codes.chunks_exact(2).enumerate() {
            assert_eq!(u16::from_le_bytes([v[0], v[1]]) as usize, n);
        }
    }
    #[test]
    fn ten_bit_ramp_uses_only_the_luma_plane() {
        let m = Mode::parse("1280x800x60").unwrap();
        let mut src = vec![0u8; 2 * m.pixels()];
        src[2..4].copy_from_slice(&480u16.to_le_bytes());
        let mut wire = vec![0; Kind::Yuv.words()];
        wire[..7].copy_from_slice(&[1, 1, 0, 1, 1, 0xf4ff0000, 80 + 6 * 256]);
        let blit = blits(m, &src, true, Kind::Yuv, &wire).unwrap();
        assert_eq!(blit[0].pixels, [0xf0ff0000]);
        assert!(blits(m, &src, false, Kind::Yuv, &wire).is_none());
    }
    #[test]
    fn compose_legacy_and_rectangles_with_validation_and_hdr_luma() {
        let m = Mode::parse("1280x800x60").unwrap();
        let src = vec![120; m.pixels()];
        let mut wire = vec![0; Kind::Badge.words()];
        wire[..5].copy_from_slice(&[16, 15, 1, 1, 0xff00ff00]);
        let badge = blits(m, &src, false, Kind::Badge, &wire).unwrap();
        wire[2] = 513;
        assert!(blits(m, &src, false, Kind::Badge, &wire).is_none());
        let mut wire = vec![0; Kind::Luma.words()];
        wire[..13].copy_from_slice(&[
            2,
            15,
            15,
            20,
            20,
            0x64ff0000,
            0,
            1279,
            799,
            1,
            1,
            0xf4ff0000,
            80 + 6 * 256,
        ]);
        let cells = blits(m, &src, false, Kind::Luma, &wire).unwrap();
        let mut atlas = Vec::new();
        compose(m, cells.iter().chain(&badge), &mut atlas);
        let read = |x: usize, y: usize| {
            atlas[atlas[1 + y / 16 * 80 + x / 16] as usize + y % 16 * 16 + x % 16]
        };
        assert_eq!(read(15, 15), 0x64ff0000);
        assert_eq!(read(16, 15), 0xff00ff00);
        assert_eq!(read(34, 34), 0x64ff0000);
        assert_eq!(read(35, 34), 0);
        assert_eq!(read(1279, 799), 0xf0ff0000);
        wire[7] = u32::MAX;
        assert!(blits(m, &src, false, Kind::Luma, &wire).is_none());
        wire[0] = 513;
        assert!(blits(m, &src, false, Kind::Luma, &wire).is_none());
        wire[..13].copy_from_slice(&[2, 0, 0, 1200, 600, 0, 0, 0, 0, 1200, 600, 0, 0]);
        assert!(blits(m, &src, false, Kind::Luma, &wire).is_none());
        compose(m, std::iter::empty(), &mut atlas);
        assert!(atlas.is_empty());
    }
}

#[cfg(test)]
#[test]
fn atlas_overflow_is_atomic_and_next_composition_recovers() {
    let mode = Mode::parse("3840x2160x60").unwrap();
    let frame = vec![32; mode.pixels()];
    let mut layers = Vec::new();
    for i in 0..3 {
        let mut reply = vec![0; Kind::Yuv.words()];
        reply[..7].copy_from_slice(&[1, i * 1024, 0, 1024, 1024, 0xffbbbbbb, 0]);
        layers.extend(blits(mode, &frame, false, Kind::Yuv, &reply).unwrap());
    }
    let mut out = Vec::new();
    assert!(!compose(mode, layers.iter(), &mut out));
    assert!(out.is_empty());
    assert!(compose(mode, layers[..2].iter(), &mut out));
    assert!(!out.is_empty());
}
