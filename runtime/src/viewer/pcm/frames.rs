//! Lease-local access to a complete CPU picture. Decoder and playback paths
//! only use try_lock; hook traffic never holds up a frame callback.
use super::*;
use crate::video::{Mode, Profile};
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_FRAME: usize = 16 * 1024 * 1024;
const MAX_READ: usize = 1024 * 1024;
const PIN_LIFETIME: Duration = Duration::from_secs(1);
const OUTPUT_LIFETIME: Duration = Duration::from_millis(100);

struct Frame {
    sequence: u64,
    mode: Mode,
    profile: Profile,
    size: usize,
    bytes: Option<Vec<u8>>,
    at: Instant,
}

struct Write {
    sequence: u64,
    mode: Mode,
    profile: Profile,
    kind: String,
    bytes: Vec<u8>,
    next: usize,
}

pub(super) struct Output {
    // Retain the pinned basis only for authorized read/modify/write
    // operations. A write-only output never gains a copy of the input.
    basis: Option<Arc<Frame>>,
    mode: Mode,
    profile: Profile,
    bytes: Vec<u8>,
    kind: String,
    at: Instant,
}

impl Output {
    pub(super) fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    /// Merge independent edits against one immutable picture, sample by
    /// sample (including 10-bit words). Distinct full replacements and
    /// disagreements on a changed sample have no order-independent answer.
    pub(super) fn combine(&mut self, other: Self) -> bool {
        let (Some(a), Some(b)) = (&self.basis, &other.basis) else {
            return false;
        };
        let (Some(src), Some(peer)) = (&a.bytes, &b.bytes) else {
            return false;
        };
        if src != peer || src.len() != self.bytes.len() || src.len() != other.bytes.len() {
            return false;
        }
        let unit = if self.profile.ten() { 2 } else { 1 };
        for ((dst, base), update) in self
            .bytes
            .chunks_exact_mut(unit)
            .zip(src.chunks_exact(unit))
            .zip(other.bytes.chunks_exact(unit))
        {
            if update != base {
                if dst != base && dst != update {
                    return false;
                }
                dst.copy_from_slice(update);
            }
        }
        true
    }
}

#[derive(Default)]
pub(super) struct Broker {
    state: Mutex<State>,
    read_source: bool,
    invalidated: AtomicBool,
}

#[derive(Default)]
struct State {
    sequence: u64,
    latest: Option<Arc<Frame>>,
    pinned: Option<Arc<Frame>>,
    write: Option<Write>,
    output: Option<Output>,
    committed_sequence: u64,
}

#[derive(serde::Serialize)]
pub(super) struct Info {
    version: u8,
    sequence: u64,
    width: u32,
    height: u32,
    size: usize,
    bits: u8,
    hdr: bool,
    full: bool,
}

impl Broker {
    pub(super) fn new(read_source: bool) -> Self {
        Self {
            state: Mutex::default(),
            read_source,
            invalidated: AtomicBool::new(false),
        }
    }

    pub(super) fn publish(&self, mode: Mode, profile: Profile, bytes: &[u8]) {
        let size = profile.size(mode);
        if mode.validate().is_err() || bytes.len() != size || size > MAX_FRAME {
            self.withdraw();
            return;
        }
        let Ok(mut state) = self.state.try_lock() else {
            return;
        };
        self.sync_locked(&mut state);
        expire_locked(&mut state);
        let identity_changed = state
            .latest
            .as_ref()
            .is_some_and(|frame| frame.mode != mode || frame.profile != profile);
        if identity_changed {
            state.pinned = None;
            state.write = None;
            state.output = None;
        }
        if !identity_changed
            && state
                .latest
                .as_ref()
                .is_some_and(|frame| frame.at.elapsed() < Duration::from_millis(50))
        {
            return;
        }
        state.sequence = state.sequence.wrapping_add(1).max(1);
        state.latest = Some(Arc::new(Frame {
            sequence: state.sequence,
            mode,
            profile,
            size,
            bytes: self.read_source.then(|| bytes.to_vec()),
            at: Instant::now(),
        }));
    }

    pub(super) fn withdraw(&self) {
        self.invalidated.store(true, Ordering::Release);
        if let Ok(mut state) = self.state.try_lock() {
            self.sync_locked(&mut state);
        }
    }

    pub(super) fn expire(&self) {
        if let Ok(mut state) = self.state.try_lock() {
            self.sync_locked(&mut state);
            expire_locked(&mut state);
        }
    }

    fn sync_locked(&self, state: &mut State) {
        if self.invalidated.swap(false, Ordering::AcqRel) {
            state.latest = None;
            state.pinned = None;
            state.write = None;
            state.output = None;
        }
    }

    pub(super) fn info(&self) -> Option<Info> {
        let mut state = self.state.try_lock().ok()?;
        self.sync_locked(&mut state);
        expire_locked(&mut state);
        let frame = state.latest.as_ref()?.clone();
        state.pinned = Some(frame.clone());
        state.write = None;
        Some(Info {
            version: 1,
            sequence: frame.sequence,
            width: frame.mode.width,
            height: frame.mode.height,
            size: frame.size,
            bits: if frame.profile.ten() { 10 } else { 8 },
            hdr: frame.profile.1,
            full: frame.profile.full(),
        })
    }

    pub(super) fn read(&self, sequence: u64, offset: usize, length: usize) -> Option<Vec<u8>> {
        if length > MAX_READ {
            return None;
        }
        let mut state = self.state.try_lock().ok()?;
        self.sync_locked(&mut state);
        expire_locked(&mut state);
        let frame = state.pinned.as_ref()?.clone();
        if !pin_valid(&state, &frame) || frame.sequence != sequence {
            return None;
        }
        let end = offset.checked_add(length)?;
        let bytes = frame.bytes.as_ref()?;
        if end > bytes.len() {
            return None;
        }
        Some(bytes[offset..end].to_vec())
    }

    pub(super) fn write(
        &self,
        sequence: u64,
        kind: &str,
        offset: usize,
        data: &[u8],
        repeat: usize,
        commit: bool,
    ) -> bool {
        if !matches!(kind, "write" | "transform" | "generate") || repeat == 0 {
            return false;
        }
        let Some(expanded_len) = data.len().checked_mul(repeat) else {
            return false;
        };
        if expanded_len == 0 || expanded_len > MAX_FRAME {
            return false;
        }
        let Some(total) = offset.checked_add(expanded_len) else {
            return false;
        };
        let Ok(mut state) = self.state.try_lock() else {
            return false;
        };
        self.sync_locked(&mut state);
        expire_locked(&mut state);
        let Some(frame) = state.pinned.as_ref().cloned() else {
            return false;
        };
        if !pin_valid(&state, &frame)
            || frame.sequence != sequence
            || total > frame.size
            || sequence <= state.committed_sequence
        {
            state.write = None;
            return false;
        }
        if offset == 0 {
            if state
                .write
                .as_ref()
                .is_some_and(|write| write.sequence == sequence)
            {
                return false;
            }
            let mut bytes = Vec::new();
            if bytes.try_reserve_exact(frame.size).is_err() {
                state.write = None;
                return false;
            }
            state.write = Some(Write {
                sequence,
                mode: frame.mode,
                profile: frame.profile,
                kind: kind.to_owned(),
                bytes,
                next: 0,
            });
        }
        let Some(write) = state.write.as_mut() else {
            return false;
        };
        if write.sequence != sequence
            || write.kind != kind
            || write.next != offset
            || frame.at.elapsed() >= PIN_LIFETIME
            || write.mode != frame.mode
            || write.profile != frame.profile
        {
            state.write = None;
            return false;
        }
        let chunk_start = write.bytes.len();
        write.bytes.extend_from_slice(data);
        let mut expanded = data.len();
        while expanded < expanded_len {
            let copy_len = expanded.min(expanded_len - expanded);
            write
                .bytes
                .extend_from_within(chunk_start..chunk_start + copy_len);
            expanded += copy_len;
        }
        write.next = total;
        if commit {
            if total != frame.size || write.bytes.len() != frame.size {
                state.write = None;
                return false;
            }
            if write.profile.ten() && !valid_ten_bit(&write.bytes) {
                state.write = None;
                return false;
            }
            if frame.at.elapsed() >= PIN_LIFETIME
                || self.invalidated.load(Ordering::Acquire)
                || state
                    .pinned
                    .as_ref()
                    .is_none_or(|pinned| pinned.sequence != sequence)
            {
                state.write = None;
                return false;
            }
            let write = state.write.take().expect("write remains present");
            state.committed_sequence = sequence;
            state.output = Some(Output {
                basis: (write.kind == "transform").then_some(frame),
                mode: write.mode,
                profile: write.profile,
                bytes: write.bytes,
                kind: write.kind,
                at: Instant::now(),
            });
            true
        } else if total == frame.size {
            state.write = None;
            false
        } else {
            true
        }
    }

    pub(super) fn take(
        &self,
        mode: Mode,
        profile: Profile,
        generated_only: bool,
    ) -> Option<Output> {
        let mut state = self.state.try_lock().ok()?;
        self.sync_locked(&mut state);
        expire_locked(&mut state);
        let output = state.output.as_ref()?;
        if output.at.elapsed() >= OUTPUT_LIFETIME {
            state.output = None;
            return None;
        }
        if output.mode != mode || output.profile != profile {
            return None;
        }
        if generated_only != (output.kind == "generate") {
            return None;
        }
        state.output.take()
    }

    pub(super) fn ready(&self, mode: Mode, profile: Profile) -> bool {
        let Ok(mut state) = self.state.try_lock() else {
            return false;
        };
        self.sync_locked(&mut state);
        expire_locked(&mut state);
        state.output.as_ref().is_some_and(|output| {
            output.at.elapsed() < OUTPUT_LIFETIME
                && output.mode == mode
                && output.profile == profile
                && output.kind == "generate"
        })
    }
}

impl Scope {
    pub(crate) fn frame_info(&self) -> Result<Vec<u8>> {
        if self.read != Some(true) || !has_frame_grant(&self.grants) {
            return Err("no approved frame scope".into());
        }
        let lease = self.media_lease().ok_or("frame scope inactive")?;
        let info = lease
            .frames
            .as_ref()
            .ok_or("frame scope inactive")?
            .info()
            .ok_or("frame unavailable")?;
        if !lease.active() {
            return Err("frame scope inactive".into());
        }
        serde_json::to_vec(&info).map_err(Into::into)
    }

    pub(crate) fn frame_read(
        &self,
        sequence: u64,
        offset: usize,
        length: usize,
    ) -> Result<Vec<u8>> {
        if self.read != Some(true)
            || !self.grants.contains(&Grant::FrameRead)
                && !self.grants.contains(&Grant::FrameTransform)
        {
            return Err("no approved frame read scope".into());
        }
        let lease = self.media_lease().ok_or("frame scope inactive")?;
        let bytes = lease
            .frames
            .as_ref()
            .ok_or("frame scope inactive")?
            .read(sequence, offset, length)
            .ok_or("frame read unavailable")?;
        if !lease.active() {
            return Err("frame scope inactive".into());
        }
        serde_json::to_vec(&serde_json::json!({"version":1,"data":bytes})).map_err(Into::into)
    }

    pub(crate) fn frame_write(
        &self,
        sequence: u64,
        kind: &str,
        offset: usize,
        data: &[u8],
        repeat: usize,
        commit: bool,
    ) -> Result<Vec<u8>> {
        if self.read != Some(true) || !kind_granted(&self.grants, kind) {
            return Err("no approved frame write scope".into());
        }
        let lease = self.media_lease().ok_or("frame scope inactive")?;
        if !lease
            .frames
            .as_ref()
            .ok_or("frame scope inactive")?
            .write(sequence, kind, offset, data, repeat, commit)
        {
            return Err("frame write unavailable".into());
        }
        if !lease.active() {
            return Err("frame scope inactive".into());
        }
        Ok(br#"{"version":1,"accepted":true}"#.to_vec())
    }
}

fn has_frame_grant(grants: &std::collections::BTreeSet<Grant>) -> bool {
    grants.iter().any(|grant| {
        matches!(
            grant,
            Grant::FrameRead | Grant::FrameWrite | Grant::FrameTransform | Grant::FrameGenerate
        )
    })
}

fn kind_granted(grants: &std::collections::BTreeSet<Grant>, kind: &str) -> bool {
    match kind {
        "write" => grants.contains(&Grant::FrameWrite),
        "transform" => grants.contains(&Grant::FrameTransform),
        "generate" => grants.contains(&Grant::FrameGenerate),
        _ => false,
    }
}

fn pin_valid(state: &State, frame: &Frame) -> bool {
    frame.at.elapsed() < PIN_LIFETIME
        && state
            .pinned
            .as_ref()
            .is_some_and(|pinned| pinned.sequence == frame.sequence)
}

fn expire_locked(state: &mut State) {
    let latest_expired = state
        .latest
        .as_ref()
        .is_some_and(|frame| frame.at.elapsed() >= PIN_LIFETIME);
    let pin_expired = state
        .pinned
        .as_ref()
        .is_some_and(|frame| frame.at.elapsed() >= PIN_LIFETIME);
    if latest_expired {
        state.latest = None;
    }
    if pin_expired || latest_expired {
        state.pinned = None;
        state.write = None;
    }
    if state
        .output
        .as_ref()
        .is_some_and(|output| output.at.elapsed() >= OUTPUT_LIFETIME)
    {
        state.output = None;
    }
}

fn valid_ten_bit(bytes: &[u8]) -> bool {
    bytes
        .chunks_exact(2)
        .all(|pair| u16::from_le_bytes([pair[0], pair[1]]) <= 1023)
}
