//! Optional observations for the ignored Scaler benchmark. Presentation
//! feedback is asynchronous. Pair the logged IDs with the measured range
//! instead of counting swaps as proof of display.
use super::*;
use crate::video::{self, WaylandFeedback};
use sdl2::rect::Rect;
use std::hash::{DefaultHasher, Hasher};

pub(super) struct Display {
    feedback: WaylandFeedback,
    events: sdl2::EventPump,
}

impl Display {
    pub(super) fn open(sdl: &sdl2::Sdl, window: &Window) -> Result<Self> {
        let mut events = sdl.event_pump()?;
        events.pump_events();
        let mut tracker = None;
        WaylandFeedback::enable_logging(window, &mut tracker);
        let feedback = tracker.ok_or("Wayland presentation feedback unavailable")?;
        // SAFETY: this thread owns the live tracker and its SDL window.
        if unsafe { video::ml_feedback_diagnostic(feedback.0.as_ptr()) } == 0 {
            return Err("Wayland presentation logging unavailable".into());
        }
        Ok(Self { feedback, events })
    }

    pub(super) fn poll(&mut self) -> Result<()> {
        for event in self.events.poll_iter() {
            if matches!(event, sdl2::event::Event::Quit { .. }) {
                return Err("benchmark window closed".into());
            }
        }
        // SAFETY: the tracker is dropped before the canvas, on the SDL thread.
        unsafe { video::ml_feedback_poll(self.feedback.0.as_ptr()) };
        Ok(())
    }

    pub(super) fn request(&self, frame: u32) {
        // SAFETY: both calls bracket SDL's swap on the owning thread.
        unsafe { video::ml_feedback_request(self.feedback.0.as_ptr(), frame.into()) };
    }

    pub(super) fn submitted(&self) {
        // SAFETY: the corresponding swap has returned, with the window still live.
        unsafe { video::ml_feedback_after_present(self.feedback.0.as_ptr()) };
    }

    pub(super) fn finish(mut self, frames: u32, warmup: u32) -> Result<()> {
        // Allow outstanding presentation callbacks to arrive before the
        // untimed overlay-withdrawal check starts using the same window.
        for _ in 0..30 {
            std::thread::sleep(std::time::Duration::from_millis(2));
            self.poll()?;
        }
        eprintln!("GL_PRESENTER submitted={frames} warmup={warmup}");
        Ok(())
    }
}

pub(super) struct Pixels {
    frame: u32,
    left: u8,
    right: u8,
    dim: usize,
    strip: u64,
}

impl Pixels {
    // Only the 4K qualification clip and default right-aligned charts have
    // these landmarks. Read a row through both alternating controls, a patch
    // inside the panel and a small part of the bandwidth graph on redraws.
    pub(super) fn read(canvas: &Canvas<Window>, frame: u32, repaint: bool) -> Result<Self> {
        let read = |r| canvas.read_pixels(r, PixelFormatEnum::RGB24);
        let row = read(Rect::new(0, 1080, 3840, 1))?;
        let left = &row[960 * 3..961 * 3];
        let right = &row[2400 * 3..2401 * 3];
        let (dark, light) = if frame % 2 == 1 {
            (left, right)
        } else {
            (right, left)
        };
        assert!(
            dark.iter().all(|v| (44..=58).contains(v))
                && light.iter().all(|v| (197..=211).contains(v)),
            "wrong Scaler controls on frame {frame}: {left:?} {right:?}"
        );
        let panel = read(Rect::new(3680, 592, 64, 10))?;
        let dim = panel
            .as_chunks::<3>()
            .0
            .iter()
            .filter(|rgb| rgb.iter().all(|&c| c < 130))
            .count();
        assert!(
            dim >= 600,
            "missing chart on frame {frame}, only {dim} dark pixels"
        );
        let strip = if repaint {
            let bytes = read(Rect::new(3180, 182, 310, 32))?;
            let mut fingerprint = DefaultHasher::new();
            fingerprint.write(&bytes);
            fingerprint.finish()
        } else {
            0
        };
        Ok(Self {
            frame,
            left: left[0],
            right: right[0],
            dim,
            strip,
        })
    }
    pub(super) fn report(&self) {
        eprintln!(
            "PIXEL {} {} {} {} {:016x}",
            self.frame, self.left, self.right, self.dim, self.strip
        );
    }
}
