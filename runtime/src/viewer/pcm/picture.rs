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
        if slot.at.is_some_and(|at| at.elapsed() < PERIOD) {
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
        slot.sequence = slot.sequence.wrapping_add(1);
        slot.pending = true;
        slot.at = Some(Instant::now());
    }

    fn take(&self) -> Option<Picture> {
        let mut slot = self.latest.lock().ok()?;
        if !std::mem::take(&mut slot.pending) || slot.at?.elapsed() >= FRESH {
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
    pub(crate) fn observe_picture(&self, mode: Mode, profile: Profile, bytes: &[u8]) {
        if self.media_hooks.slots[0].get().is_none()
            || mode.validate().is_err()
            || bytes.len() != profile.size(mode)
        {
            return;
        }
        for slot in &self.media_hooks.slots {
            let Some(lease) = slot.get() else { break };
            if let Some(observer) = &lease.picture
                && lease.active()
            {
                observer.publish(mode, profile, bytes);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
