//! One low-resolution sample of a real decoded picture. Never download a GPU
//! surface or wait for a worker on the playback thread.
use super::*;
use crate::video::{Mode, Profile};

const WIDTH: usize = 64;
const HEIGHT: usize = 36;
const WORDS: usize = WIDTH * HEIGHT * 3;
const PERIOD: Duration = Duration::from_millis(50);

#[derive(Default)]
pub(super) struct Observer {
    latest: Mutex<Latest>,
}

struct Latest {
    at: Option<Instant>,
    pending: bool,
    sequence: u64,
    mode: Option<(u32, u32, i32, bool)>,
    ten: bool,
    hdr: bool,
    yuv: [u16; WORDS],
}

impl Default for Latest {
    fn default() -> Self {
        Self {
            at: None,
            pending: false,
            sequence: 0,
            mode: None,
            ten: false,
            hdr: false,
            yuv: [0; WORDS],
        }
    }
}

#[derive(serde::Serialize)]
pub(crate) struct Picture {
    sequence: u64,
    width: usize,
    height: usize,
    bits: u8,
    hdr: bool,
    yuv: Vec<u16>,
}

impl Observer {
    // Call only after validating the complete, tightly packed Y/U/V frame.
    fn publish(&self, mode: Mode, profile: Profile, bytes: &[u8]) {
        let Ok(mut slot) = self.latest.try_lock() else {
            return;
        };
        let identity = (mode.width, mode.height, profile.0, profile.1);
        if slot.mode == Some(identity) && slot.at.is_some_and(|at| at.elapsed() < PERIOD) {
            return;
        }
        let (w, h) = (mode.width as usize, mode.height as usize);
        let step = if profile.full() { 1 } else { 2 };
        let stride = w.div_ceil(step);
        let chroma = stride * h.div_ceil(step);
        let value = |offset: usize| {
            if profile.ten() {
                u16::from_le_bytes([bytes[offset * 2], bytes[offset * 2 + 1]]) & 1023
            } else {
                u16::from(bytes[offset])
            }
        };
        for y in 0..HEIGHT {
            let row = (2 * y + 1) * h / (2 * HEIGHT);
            for x in 0..WIDTH {
                let col = (2 * x + 1) * w / (2 * WIDTH);
                let uv = w * h + (row / step) * stride + col / step;
                let pos = (y * WIDTH + x) * 3;
                slot.yuv[pos] = value(row * w + col);
                slot.yuv[pos + 1] = value(uv);
                slot.yuv[pos + 2] = value(uv + chroma);
            }
        }
        slot.ten = profile.ten();
        slot.hdr = profile.1;
        slot.mode = Some(identity);
        slot.sequence = slot.sequence.wrapping_add(1);
        slot.pending = true;
        slot.at = Some(Instant::now());
    }

    fn take(&self) -> Option<Picture> {
        let mut slot = self.latest.lock().ok()?;
        if !std::mem::take(&mut slot.pending) || slot.at?.elapsed() >= FRESH {
            if slot.at.is_some_and(|at| at.elapsed() >= FRESH) {
                slot.at = None;
            }
            return None;
        }
        Some(Picture {
            sequence: slot.sequence,
            width: WIDTH,
            height: HEIGHT,
            bits: if slot.ten { 10 } else { 8 },
            hdr: slot.hdr,
            yuv: slot.yuv.to_vec(),
        })
    }
}

impl Scope {
    pub(crate) fn picture_snapshot(&self) -> Option<Picture> {
        let lease = self.media_lease()?;
        let picture = lease.picture.as_ref()?.take()?;
        lease.active().then_some(picture)
    }
}

impl Viewer {
    /// A live, approved observer needs the decoder's CPU picture buffer. This
    /// is checked before selecting the GPU-direct route; it never waits for a
    /// scope, renderer, or worker.
    pub(crate) fn picture_download_required(&self) -> bool {
        self.media_hooks.snapshot().iter().any(|slot| {
            slot.as_ref().is_some_and(|lease| {
                if !lease.active() {
                    lease.withdraw();
                    return false;
                }
                if let Some(frames) = &lease.frames {
                    frames.expire();
                }
                lease.picture.is_some()
                    || lease.frames.is_some()
                    || lease.monochrome.load(Ordering::Acquire)
            })
        })
    }

    // Replace at most once, then apply the active display preference.
    pub(crate) fn apply_picture_plan(&self, mode: Mode, profile: Profile, bytes: &mut [u8]) {
        if mode.validate().is_err() || bytes.len() != profile.size(mode) {
            return;
        }
        if let Some(replacement) = self.take_frame_output(mode, profile)
            && replacement.len() == bytes.len()
        {
            bytes.copy_from_slice(&replacement);
        }
        self.apply_monochrome(mode, profile, bytes);
    }

    pub(crate) fn apply_monochrome(&self, mode: Mode, profile: Profile, bytes: &mut [u8]) {
        if mode.validate().is_err() || bytes.len() != profile.size(mode) {
            return;
        }
        if !self.media_hooks.snapshot().iter().any(|slot| {
            slot.as_ref()
                .is_some_and(|lease| lease.monochrome.load(Ordering::Acquire) && lease.active())
        }) {
            return;
        }
        let pixels = mode.width as usize * mode.height as usize;
        if profile.ten() {
            bytes[2 * pixels..]
                .as_chunks_mut::<2>()
                .0
                .fill(512u16.to_le_bytes());
        } else {
            bytes[pixels..].fill(128);
        }
    }

    pub(crate) fn observe_picture(&self, mode: Mode, profile: Profile, bytes: &[u8]) {
        if !self.picture_download_required() {
            return;
        }
        if mode.validate().is_err() || bytes.len() != profile.size(mode) {
            for slot in &self.media_hooks.snapshot() {
                if let Some(lease) = slot.as_ref()
                    && lease.active()
                {
                    if let Some(observer) = &lease.picture {
                        observer.withdraw();
                    }
                    if let Some(frames) = &lease.frames {
                        frames.withdraw();
                    }
                }
            }
            return;
        }
        for slot in &self.media_hooks.snapshot() {
            let Some(lease) = slot.as_ref() else { continue };
            if lease.active() {
                if let Some(observer) = &lease.picture {
                    observer.publish(mode, profile, bytes);
                }
                if let Some(frames) = &lease.frames {
                    frames.publish(mode, profile, bytes);
                }
            }
        }
    }

    pub(crate) fn take_generated(&self, mode: Mode, profile: Profile) -> Option<Vec<u8>> {
        if mode.validate().is_err() {
            return None;
        }
        self.collect_outputs(mode, profile, true)
    }

    fn take_frame_output(&self, mode: Mode, profile: Profile) -> Option<Vec<u8>> {
        self.collect_outputs(mode, profile, false)
    }

    fn collect_outputs(&self, mode: Mode, profile: Profile, generated: bool) -> Option<Vec<u8>> {
        let leases = self.media_hooks.snapshot();
        let mut selected: Option<frames::Output> = None;
        let mut participants = [false; SLOTS];
        let mut conflict = false;
        for (index, slot) in leases.iter().enumerate() {
            let Some(lease) = slot.as_ref().filter(|l| l.active()) else {
                continue;
            };
            let Some(output) = lease
                .frames
                .as_ref()
                .and_then(|f| f.take(mode, profile, generated))
            else {
                continue;
            };
            participants[index] = true;
            if let Some(first) = &mut selected {
                // Drain the entire batch even after the first disagreement.
                if !conflict {
                    conflict = !first.combine(output);
                }
            } else {
                selected = Some(output)
            }
        }
        let output = selected?;
        let contributors = || {
            leases
                .iter()
                .zip(participants)
                .filter_map(|(s, used)| s.as_ref().filter(|_| used))
        };
        if contributors().any(|l| !l.active()) {
            return None;
        }
        if conflict {
            if !self.media_hooks.conflict.swap(true, Ordering::Relaxed) {
                let owners = contributors()
                    .map(|l| l.owner.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                crate::incident::warn(
                    "viewer.frame.conflict",
                    "Incompatible full-frame outputs",
                    owners,
                    "Discarding the conflicting batch. Use disjoint transforms or a single replacement per presentation slot",
                );
            }
            return None;
        }
        self.media_hooks.conflict.store(false, Ordering::Relaxed);
        Some(output.into_bytes())
    }

    pub(crate) fn generation_ready(&self, mode: Mode, profile: Profile) -> bool {
        mode.validate().is_ok()
            && self.media_hooks.snapshot().iter().any(|slot| {
                slot.as_ref().is_some_and(|lease| {
                    lease.active()
                        && lease
                            .frames
                            .as_ref()
                            .is_some_and(|frames| frames.ready(mode, profile))
                })
            })
    }
}

impl Observer {
    pub(super) fn withdraw(&self) {
        if let Ok(mut slot) = self.latest.try_lock() {
            slot.pending = false;
            slot.at = None;
            slot.mode = None;
        }
    }
}

#[cfg(test)]
mod tests {
    mod frame_tests {
        include!("frame_tests.rs");
    }
    use super::*;

    fn scope(viewer: &Arc<Viewer>, grants: &[Grant]) -> Scope {
        let mut scope = Scope::new(
            viewer.clone(),
            "core.session-hooks.meter".into(),
            Some([1; 32]),
            grants.iter().copied().collect(),
            BTreeSet::new(),
            Arc::new(|| true),
        );
        scope.launcher = Some(Arc::default());
        scope.answer("hello 0123456789abcdef0123456789abcdef");
        let stop = Cancellation::default();
        assert!(
            scope
                .request(&stop, 1, br#"{"op":"snapshot"}"#)
                .unwrap()
                .is_none()
        );
        scope.answer("1 allow");
        assert!(scope.complete(&stop).unwrap().1.is_some());
        scope
    }

    #[test]
    fn monochrome_preserves_luma_and_does_not_authorize_readback() {
        let viewer = Arc::new(Viewer::default());
        let mut control = scope(&viewer, &[Grant::Monochrome]);
        assert!(!viewer.picture_download_required());
        let stop = Cancellation::default();
        let request = br#"{"op":"monochrome","enabled":true}"#;
        assert!(control.request(&stop, 2, request).unwrap().is_some());
        assert!(viewer.picture_download_required());
        let mode = Mode::parse("513x259x60").unwrap();
        for name in ["h264", "hevc-444", "hevc10", "av110-444-hdr"] {
            let profile = Profile::parse(name).unwrap();
            let mut frame = vec![17; profile.size(mode)];
            viewer.observe_picture(mode, profile, &frame);
            assert!(control.picture_snapshot().is_none());
            viewer.apply_picture_plan(mode, profile, &mut frame[1..]);
            assert!(frame.iter().all(|v| *v == 17));
            viewer.apply_picture_plan(mode, profile, &mut frame);
            let offset = 513 * 259 * if profile.ten() { 2 } else { 1 };
            assert!(frame[..offset].iter().all(|v| *v == 17));
            if profile.ten() {
                assert!(
                    frame[offset..]
                        .chunks_exact(2)
                        .all(|v| v == 512u16.to_le_bytes())
                );
            } else {
                assert!(frame[offset..].iter().all(|v| *v == 128));
            }
        }
        control.answer("revoke");
        assert!(!viewer.picture_download_required());
        assert!(control.request(&stop, 3, request).is_err());
        let mut observer = scope(&viewer, &[Grant::VideoSamples]);
        assert!(observer.request(&stop, 4, request).is_err());
        let mut frame = vec![29; Profile::H264.size(mode)];
        viewer.apply_picture_plan(mode, Profile::H264, &mut frame);
        assert!(frame.iter().all(|v| *v == 29));
    }

    #[test]
    fn download_is_required_only_for_live_approved_picture_observers() {
        let viewer = Arc::new(Viewer::default());
        assert!(!viewer.picture_download_required());

        let mut picture = Scope::new(
            viewer.clone(),
            "core.session-hooks.meter".into(),
            Some([1; 32]),
            [Grant::VideoSamples].into_iter().collect(),
            BTreeSet::new(),
            Arc::new(|| true),
        );
        picture.launcher = Some(Arc::default());
        picture.answer("hello 0123456789abcdef0123456789abcdef");
        let stop = Cancellation::default();
        assert!(
            picture
                .request(&stop, 1, br#"{"op":"snapshot"}"#)
                .unwrap()
                .is_none()
        );
        assert!(!viewer.picture_download_required());
        picture.answer("1 allow");
        assert!(picture.complete(&stop).unwrap().1.is_some());
        assert!(viewer.picture_download_required());

        let audio = scope(&viewer, &[Grant::AudioSamples, Grant::VideoSamples]);
        assert!(viewer.picture_download_required());
        picture.answer("revoke");
        assert!(picture.request(&stop, 2, br#"{"op":"snapshot"}"#).is_err());
        assert!(viewer.picture_download_required());
        audio.answer("revoke");
        assert!(!viewer.picture_download_required());
    }

    #[test]
    fn mode_changes_replace_recent_samples_and_bad_layouts_withdraw_them() {
        let viewer = Arc::new(Viewer::default());
        let scope = scope(&viewer, &[Grant::VideoSamples]);
        let first_mode = Mode::parse("513x259x60").unwrap();
        let second_mode = Mode::parse("512x260x60").unwrap();
        let profile = Profile::parse("h264").unwrap();

        viewer.observe_picture(first_mode, profile, &vec![11; profile.size(first_mode)]);
        assert_eq!(scope.picture_snapshot().unwrap().yuv[0], 11);
        viewer.observe_picture(second_mode, profile, &vec![77; profile.size(second_mode)]);
        assert_eq!(scope.picture_snapshot().unwrap().yuv[0], 77);

        viewer.observe_picture(second_mode, profile, &[0; 4]);
        assert!(scope.picture_snapshot().is_none());
    }

    #[test]
    fn picture_observation_is_scoped_and_does_not_queue_on_the_playback_thread() {
        let viewer = Arc::new(Viewer::default());
        let mut scope = Scope::new(
            viewer.clone(),
            "core.session-hooks.meter".into(),
            Some([1; 32]),
            [Grant::VideoSamples].into_iter().collect(),
            BTreeSet::new(),
            Arc::new(|| true),
        );
        scope.launcher = Some(Arc::default());
        scope.answer("hello 0123456789abcdef0123456789abcdef");
        let stop = Cancellation::default();
        let mode = Mode::parse("513x259x60").unwrap();
        let profile = Profile::parse("hevc10-hdr").unwrap();
        let mut bytes = vec![0; profile.size(mode)];
        let chroma = (bytes.len() / 2 - mode.pixels()) / 2;
        for (i, sample) in bytes.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let value: u16 = if i < mode.pixels() {
                (i % 1024) as u16
            } else if i < mode.pixels() + chroma {
                255
            } else {
                998
            };
            *sample = (value | 0xf000).to_le_bytes();
        }
        assert!(
            scope
                .request(&stop, 1, br#"{"op":"snapshot"}"#)
                .unwrap()
                .is_none()
        );
        viewer.observe_picture(mode, profile, &bytes);
        scope.answer("1 allow");
        assert!(scope.complete(&stop).unwrap().1.is_some());
        assert!(scope.picture_snapshot().is_none());
        assert!(scope.mix(50, 0, false, 32768).is_err());
        let observer = scope.media_lease().unwrap().picture.as_ref().unwrap();
        let held = observer.latest.lock().unwrap();
        viewer.observe_picture(mode, profile, &bytes);
        drop(held);
        viewer.observe_picture(mode, profile, &[]);
        viewer.observe_picture(mode, profile, &bytes[1..]);
        Viewer::default().observe_picture(mode, profile, &bytes);
        assert!(scope.picture_snapshot().is_none());
        viewer.observe_picture(mode, profile, &bytes);
        let first = scope.picture_snapshot().unwrap();
        assert_eq!((first.sequence, first.bits, first.hdr), (1, 10, true));
        assert_eq!(&first.yuv[..3], &[(3 * 513 + 4) % 1024, 255, 998]);
        assert_eq!(
            &first.yuv[WORDS - 3..],
            &[((255u32 * 513 + 508) % 1024) as u16, 255, 998]
        );
        assert!(scope.picture_snapshot().is_none());
        let expire = || observer.latest.lock().unwrap().at = Some(Instant::now() - FRESH);
        expire();
        viewer.observe_picture(mode, profile, &bytes);
        expire();
        assert!(scope.picture_snapshot().is_none());
        viewer.observe_picture(mode, profile, &bytes);
        assert!(observer.latest.lock().unwrap().pending);
        scope.answer("revoke");
        assert!(scope.picture_snapshot().is_none());
    }
}
