//! Session-local video layers. No plugin owns transport or pairing state.
use super::*;
use crate::plugins::sdk_worker::{Builtin, grayscale, renderer};

pub(super) trait PostProcess {
    #[cfg(target_os = "macos")]
    fn metal_channel(&self) -> Option<NonNull<c_void>> {
        None
    }

    #[cfg(windows)]
    fn dxgi_desaturation(&self) -> Option<u8> {
        None
    }
    fn apply(&mut self, frame: &mut Frame) -> Result<()>;
    fn can_redraw(&self) -> bool {
        false
    }
    fn redraw(&mut self, _now: u64) -> Result<bool> {
        Ok(false)
    }
    fn schedule(&mut self, _: &FrameMeta, _: u32, _: &mut [u32]) -> Result<usize> {
        Ok(0)
    }
    fn extra(&mut self, _frame: &mut Frame, _now: u64, _index: u32) -> Result<bool> {
        Ok(false)
    }
    fn submitted(&mut self, _generated: bool, _accepted: bool) {}

    #[cfg(linux_pyrowave)]
    // False keeps the entire ordered chain on CPU planes. Applying an
    // earlier layer in the final shader would reverse the declared order.
    fn vulkan(&self, _: &mut vulkan::Filters, _: Profile) -> bool {
        false
    }
}

pub(super) struct Grayscale {
    table: Box<crate::plugins::LumaLut>,
    uniform: Option<u8>,
    strength: u8,
}
crate::plugins::builtin!(
    Grayscale,
    "grayscale",
    "Grayscale",
    "post-process/1",
    Self::settings
);
impl Grayscale {
    fn settings() -> Vec<crate::plugins::manifest::Setting> {
        vec![crate::plugins::manifest::Setting {
            key: "strength".into(),
            label: "Desaturation (%)".into(),
            help: "Applies when Grayscale is on. At 100% all color is removed.".into(),
            kind: "integer".into(),
            default: 100.into(),
            min: Some(0),
            max: Some(100),
            choices: Vec::new(),
        }]
    }

    pub(super) fn from_preferences(
        prefs: &mut crate::plugins::packaged::Preferences,
    ) -> Result<Self> {
        let config = prefs.linked(Self::MODULE)?;
        let strength = config["strength"]
            .as_u64()
            .ok_or("invalid grayscale strength")?;
        Self::new(strength.try_into()?)
    }

    fn new(strength: u8) -> Result<Self> {
        let mut worker = Builtin::new(Self::MODULE.id)?;
        let tables = worker.request(&[strength], grayscale::TABLE_BYTES)?;
        let table = Box::new(streaming_client_plugins::parse_lut(&tables)?);
        // The Vulkan shader uses a linear desaturation coefficient. Sample
        // the worker's transform 100 codes below neutral to get it exactly.
        let coefficient = tables[128 - 100]
            .checked_sub(128 - 100)
            .ok_or("invalid grayscale coefficient")?;
        if coefficient > 100 || coefficient != strength {
            return Err("inconsistent grayscale transform".into());
        }
        let uniform = tables[..256]
            .iter()
            .all(|&v| v == tables[0])
            .then_some(tables[0]);
        Ok(Self {
            table,
            uniform,
            strength: coefficient,
        })
    }
}

impl PostProcess for Grayscale {
    #[cfg(windows)]
    fn dxgi_desaturation(&self) -> Option<u8> {
        Some(self.strength)
    }
    #[cfg(linux_pyrowave)]
    fn vulkan(&self, filters: &mut vulkan::Filters, _: Profile) -> bool {
        filters.desaturate = self.strength.into();
        true
    }

    fn apply(&mut self, frame: &mut Frame) -> Result<()> {
        if self.strength == 0 {
            return Ok(());
        }
        let ten = frame.2.ten();
        let bytes = frame.3.pixels() * if ten { 2 } else { 1 };
        let chroma = &mut frame.0[bytes..];
        if !ten && let Some(value) = self.uniform {
            chroma.fill(value);
        } else {
            self.table.map_luma(chroma, ten);
        }
        Ok(())
    }
}

impl PostProcess for crate::plugins::LumaLut {
    #[cfg(linux_pyrowave)]
    fn vulkan(&self, filters: &mut vulkan::Filters, profile: Profile) -> bool {
        filters.luma = Some(self.video_table(profile.ten()));
        true
    }

    fn apply(&mut self, frame: &mut Frame) -> Result<()> {
        let ten = frame.2.ten();
        let bytes = frame.3.pixels() * if ten { 2 } else { 1 };
        self.map_luma(&mut frame.0[..bytes], ten);
        Ok(())
    }
}

// SDL feedback is optional. A future native presenter must own its own
// swapchain and report correlated display feedback separately from submit.
pub(super) trait Renderer {
    #[cfg(target_os = "macos")]
    fn metal_input(&self, _: NonNull<c_void>) -> bool {
        false
    }

    #[cfg(streaming_media)]
    fn measured_drawing(&mut self) -> Option<&mut drawing::Drawing> {
        None
    }
    #[cfg(windows)]
    fn shared_texture(&mut self, _: &std::os::windows::io::OwnedHandle, _: u8) -> bool {
        false
    }
    #[cfg(windows)]
    fn acquire_shared(&mut self) -> bool {
        false
    }
    #[cfg(windows)]
    fn release_shared(&mut self) -> bool {
        false
    }
    #[cfg(target_os = "linux")]
    fn local_target(&mut self) -> Option<&mut Option<local::Picture>> {
        None
    }
    fn composition_active(&self) -> bool {
        false
    }
    fn overlap_input_with_decode(&self) -> bool {
        false
    }
    // Only a presenter without a per-packet admission decision may allow
    // the linked VA decoder to submit a successor before the current draw.
    #[cfg(target_os = "linux")]
    fn overlap_packet_with_draw(&self) -> bool {
        false
    }
    #[cfg(target_os = "linux")]
    fn fixed_queue(&self) -> bool {
        false
    }
    #[cfg(target_os = "linux")]
    fn replacement_time(&self, _fps: i32) -> bool {
        false
    }
    fn prepare_handoff(&mut self, _: &Frame, _: u64, _: bool) -> Result<()> {
        Ok(())
    }
    fn queue_horizon_us(&self) -> u64 {
        0
    }
    fn vrr_active(&self) -> bool {
        false
    }
    fn ullm_rate_limit_hz(&self) -> Option<i32> {
        None
    }
    fn start_trace(&mut self, _: &crate::diagnostics::Trace) {}
    fn observation(&self) -> Option<crate::diagnostics::Sample> {
        None
    }
    fn resolve_trace(&self, _: u64, _: &mut crate::diagnostics::Sample) -> bool {
        true
    }
    fn timing_snapshot(&self) -> Option<streaming_client_sdk::timing_feed::TimingSnapshot> {
        None
    }
    #[cfg(sdl_presenter)]
    fn configure_stats(
        &mut self,
        _: streaming_client_sdk::timing_feed::StatsLayout,
        _: bool,
    ) -> Result<()> {
        Ok(())
    }
    fn native_stats(&mut self, _: bool) -> bool {
        false
    }
    fn check_next_upload(&mut self) {}
    fn decoder_output(&mut self, _: &FrameMeta, _: Option<u64>) -> u64 {
        0
    }
    #[cfg(windows)]
    fn receive_pyro_planes(
        &mut self,
        _: NonNull<c_void>,
        _: u64,
        _: &mut FrameMeta,
        _: &AccessUnit,
    ) -> i32 {
        0
    }
    fn handoff_ready(&mut self) -> Result<bool> {
        Ok(true)
    }
    fn wait_for_handoff(&self) {}
    // Read-only generation for renderers that can use a partial picture.
    fn packet_header(&self) -> Option<u64> {
        None
    }
    fn idle_timeout(&self, limit: Duration) -> Duration {
        limit
    }
    fn on_idle(&mut self) -> Result<()> {
        Ok(())
    }
    fn before_decode(&mut self, _: &AccessUnit) -> Result<bool> {
        Ok(false)
    }
    fn local_skip(&mut self, _: &Frame) -> Option<crate::diagnostics::Sample> {
        None
    }
    fn reset_timing(&mut self) {}
    // Draw plugins live with the renderer that owns their graphics device.
    fn can_redraw(&self) -> bool {
        false
    }
    fn redraw(&mut self, _now: u64) -> Result<bool> {
        Ok(false)
    }
    /// How they moved the picture during the last submit.
    fn viewport(&self) -> Option<crate::desktop::provider::Viewport> {
        None
    }
    /// What they show that takes input, topmost first.
    fn panels(&self) -> &[crate::desktop::Panel] {
        &[]
    }
    /// The user clicked this one.
    fn raise(&mut self, _panel: String) {}
    fn submit(&mut self, frame: &Frame, id: u64, oracle: Option<&mut Oracle>)
    -> Result<Submission>;
    fn toggle_overlay(&mut self);
    fn enable_feedback(&mut self);
    fn suspend_feedback(&mut self);
    fn resize_feedback(&mut self) {
        self.suspend_feedback();
    }
    #[cfg(all(test, target_os = "linux"))]
    fn fixture_feedback(&mut self) -> Option<wayland_lifecycle::State<'_>> {
        None
    }
    fn poll_feedback(&mut self);
}
/// The renderer selects its display path and passes in the worker. Only the
/// viewer can touch the graphics objects. Reuse the validated plan until an
/// input changes, with separate entries for real and generated pictures.
pub(super) struct RenderPolicy {
    worker: Builtin,
    plans: [Option<([u8; 8], u8)>; 2],
}

#[derive(Default)]
pub(super) struct PassInputs {
    pub(super) verify: bool,
    pub(super) repair: bool,
    pub(super) feedback: bool,
    pub(super) auto_feedback: bool,
    pub(super) overlay: bool,
    pub(super) stats: bool,
}

impl RenderPolicy {
    pub(super) fn new(id: &'static str) -> Result<Self> {
        Ok(Self {
            worker: Builtin::new(id)?,
            plans: [None; 2],
        })
    }

    pub(super) fn query<const N: usize>(&mut self, input: &[u8]) -> Result<[u8; N]> {
        self.worker
            .request(input, N)?
            .try_into()
            .map_err(|_| "unexpected renderer policy reply".into())
    }

    pub(super) fn passes(&mut self, frame: &Frame, inputs: PassInputs) -> Result<u8> {
        let PassInputs {
            verify,
            repair,
            feedback,
            auto_feedback,
            overlay,
            stats,
        } = inputs;
        let generated = frame.1.generated();
        let key = [
            renderer::FRAME,
            generated.into(),
            verify.into(),
            repair.into(),
            feedback.into(),
            auto_feedback.into(),
            overlay.into(),
            stats.into(),
        ];
        let index = usize::from(generated);
        if let Some((last, plan)) = self.plans[index]
            && last == key
        {
            return Ok(plan);
        }
        let [plan] = self.query(&key)?;
        let allowed = (u8::from(repair && !generated && !verify) * renderer::REPAIR)
            | (u8::from(feedback && !auto_feedback) * renderer::GATE)
            | (u8::from(overlay) * renderer::OVERLAY)
            | (u8::from(stats) * renderer::STATS);
        if plan & !allowed != 0 {
            return Err("unavailable rendering pass".into());
        }
        self.plans[index] = Some((key, plan));
        Ok(plan)
    }
}

// Even if a newer frame has decoded, the picture still needs filtering,
// drawing and a swap. Leave at least five eighths of the interval for
// that work. Only use local swap times from this renderer.
#[cfg(all(target_os = "linux", sdl_presenter))]
fn can_redraw_before_swap(last: u64, now: u64, fps: i32) -> bool {
    fps > 0 && last != 0 && now >= last && now - last <= 375_000 / fps as u64
}

pub(super) struct SdlRenderer<'a> {
    #[cfg(target_os = "macos")]
    pub(super) metal: Option<metal::Presenter>,
    #[cfg(target_os = "linux")]
    pub(super) local: Option<local::Picture>,
    pub(super) policy: &'a mut RenderPolicy,
    pub(super) trace_sample: Option<crate::diagnostics::Sample>,
    #[cfg(all(target_os = "linux", sdl_presenter))]
    pub(super) last_swap_us: u64,
    #[cfg(sdl_presenter)]
    pub(super) swap_lead: u64,
    #[cfg(sdl_presenter)]
    pub(super) scheduled: bool,
    #[cfg(sdl_presenter)]
    pub(super) adaptive: bool,
    #[cfg(sdl_presenter)]
    pub(super) auto_feedback: bool,
    #[cfg(sdl_presenter)]
    pub(super) hud: sdl_hud::Hud,
    #[cfg(sdl_presenter)]
    pub(super) repair: Option<&'a mut smoothing::Smoothing>,
    #[cfg(sdl_presenter)]
    pub(super) drawing: Option<drawing::GlDrawing>,
    pub(super) overlay: SubmitGraph,
    pub(super) canvas: &'a mut Canvas<Window>,
    pub(super) texture: Texture<'a>,
    pub(super) feedback: Option<WaylandFeedback>,
    pub(super) retired: bool,
    #[cfg(all(test, target_os = "linux"))]
    pub(super) readback: Option<Option<[u8; 32]>>,
}
crate::plugins::builtin!(
    SdlRenderer<'_>,
    "sdl-render",
    "SDL renderer",
    "video-render/1"
);

impl Renderer for SdlRenderer<'_> {
    #[cfg(target_os = "macos")]
    fn metal_input(&self, channel: NonNull<c_void>) -> bool {
        self.repair.is_none()
            && self
                .drawing
                .as_ref()
                .is_some_and(|d| d.plugins.metal_input(channel))
    }

    #[cfg(target_os = "linux")]
    fn overlap_packet_with_draw(&self) -> bool {
        true
    }
    #[cfg(all(target_os = "linux", sdl_presenter))]
    fn fixed_queue(&self) -> bool {
        self.feedback.is_some()
            && !self.auto_feedback
            && !self.adaptive
            && !self.scheduled
            && self.repair.is_none()
            && self.canvas.window().subsystem().current_video_driver() == "wayland"
    }
    #[cfg(all(target_os = "linux", sdl_presenter))]
    fn replacement_time(&self, fps: i32) -> bool {
        can_redraw_before_swap(self.last_swap_us, unsafe { ml_frame_clock() }, fps)
    }

    #[cfg(sdl_presenter)]
    fn measured_drawing(&mut self) -> Option<&mut drawing::Drawing> {
        Some(&mut self.drawing.as_mut()?.plugins)
    }
    #[cfg(target_os = "linux")]
    fn local_target(&mut self) -> Option<&mut Option<local::Picture>> {
        Some(&mut self.local)
    }
    fn start_trace(&mut self, _: &crate::diagnostics::Trace) {
        self.trace_sample = Some(Default::default());
    }
    fn observation(&self) -> Option<crate::diagnostics::Sample> {
        self.trace_sample
    }
    #[cfg(target_os = "linux")]
    fn resolve_trace(&self, _: u64, sample: &mut crate::diagnostics::Sample) -> bool {
        self.feedback.as_ref().is_none_or(|f| f.resolve(sample))
    }
    #[cfg(sdl_presenter)]
    fn viewport(&self) -> Option<crate::desktop::provider::Viewport> {
        self.drawing.as_ref()?.plugins.viewport
    }
    #[cfg(sdl_presenter)]
    fn panels(&self) -> &[crate::desktop::Panel] {
        self.drawing.as_ref().map_or(&[], |d| &d.plugins.panels)
    }
    #[cfg(sdl_presenter)]
    fn raise(&mut self, panel: String) {
        if let Some(d) = &mut self.drawing {
            d.plugins.raise = Some(panel);
        }
    }
    #[cfg(sdl_presenter)]
    fn can_redraw(&self) -> bool {
        self.drawing
            .as_ref()
            .is_some_and(|d| d.plugins.can_redraw())
    }
    #[cfg(sdl_presenter)]
    fn redraw(&mut self, now: u64) -> Result<bool> {
        Ok(self.drawing.as_mut().is_some_and(|d| d.plugins.redraw(now)))
    }
    #[cfg(sdl_presenter)]
    fn composition_active(&self) -> bool {
        self.scheduled
    }
    #[cfg(sdl_presenter)]
    fn vrr_active(&self) -> bool {
        self.adaptive
    }
    #[cfg(sdl_presenter)]
    fn configure_stats(
        &mut self,
        layout: streaming_client_sdk::timing_feed::StatsLayout,
        feed: bool,
    ) -> Result<()> {
        self.hud.configure(layout, feed)?;
        if feed {
            sdl_hud::Hud::open_tracker(
                self.canvas.window(),
                &mut self.feedback,
                &mut self.auto_feedback,
            );
        }
        Ok(())
    }
    #[cfg(sdl_presenter)]
    fn timing_snapshot(&self) -> Option<streaming_client_sdk::timing_feed::TimingSnapshot> {
        let presenter = match self.canvas.info().name {
            "opengl" => "sdl-opengl",
            "opengles2" => "sdl-opengles2",
            "metal" => "sdl-metal",
            "software" => "sdl-software",
            _ => "sdl",
        };
        self.hud
            .snapshot(self.canvas.window(), presenter, self.feedback.as_ref())
    }
    #[cfg(sdl_presenter)]
    fn native_stats(&mut self, enabled: bool) -> bool {
        self.hud.visibility(
            enabled,
            self.canvas.window(),
            &mut self.feedback,
            &mut self.auto_feedback,
        );
        true
    }
    #[cfg(sdl_presenter)]
    fn decoder_output(&mut self, meta: &FrameMeta, completed: Option<u64>) -> u64 {
        let now = completed.unwrap_or_else(|| unsafe { ml_frame_clock() });
        unsafe { sdl_hud::ml_stats_decode(now, meta.reassembled_us, meta.decode_submit_us) };
        now
    }
    #[cfg(sdl_presenter)]
    fn reset_timing(&mut self) {
        self.hud.reset();
        if let Some(d) = &mut self.drawing {
            d.reset();
        }
        if let Some(repair) = &mut self.repair {
            repair.reset();
        }
    }
    fn submit(
        &mut self,
        frame: &Frame,
        id: u64,
        mut oracle: Option<&mut Oracle>,
    ) -> Result<Submission> {
        #[cfg(sdl_presenter)]
        let (repair, auto_feedback, stats) =
            (self.repair.is_some(), self.auto_feedback, self.hud.enabled);
        #[cfg(not(sdl_presenter))]
        let (repair, auto_feedback, stats) = (false, false, false);
        let passes = self.policy.passes(
            frame,
            PassInputs {
                verify: false,
                repair,
                feedback: self.feedback.is_some(),
                auto_feedback,
                overlay: self.overlay.enabled,
                stats,
            },
        )?;
        #[cfg(sdl_presenter)]
        let mut start = unsafe { ml_frame_clock() };
        if let Some(sample) = &mut self.trace_sample {
            *sample = frame.trace_sample(id);
        }
        #[cfg(sdl_presenter)]
        let planned = self.drawing.as_mut().is_some_and(|d| d.effect(frame));
        #[cfg(not(sdl_presenter))]
        let planned = false;
        #[cfg(target_os = "macos")]
        {
            if frame.6.is_some() && self.metal.is_none() {
                self.metal = Some(metal::Presenter::open(self.canvas.window(), frame.2.1)?);
            } else if !frame.2.1 && frame.6.is_none() {
                self.metal = None;
            }
        }
        #[cfg(target_os = "macos")]
        let planned = if let Some(view) = &mut self.metal {
            view.begin(frame, self.canvas)?;
            true
        } else {
            planned
        };
        if !planned {
            self.texture
                .update(None, &frame.0, frame.3.width as usize)?;
            self.canvas.clear();
            self.canvas.copy(&self.texture, None, None)?;
        }
        // A generated picture has no source time, so FSR must not see it.
        #[cfg(sdl_presenter)]
        let mut repair = self
            .repair
            .as_deref_mut()
            .filter(|_| passes & renderer::REPAIR != 0);
        #[cfg(sdl_presenter)]
        let reconstructed = repair.as_mut().is_some_and(|repair| {
            repair.prepare(frame, id, self.canvas.window(), self.adaptive, false)
        });
        #[cfg(sdl_presenter)]
        if let Some(d) = &mut self.drawing
            && !d.draw(&frame.1, id, repair.as_ref().map_or(0, |r| r.target))
        {
            self.drawing = None;
            crate::incident::warn(
                "video.draw.frame",
                "Draw plugins disabled",
                "OpenGL drawing failed",
                "Continuing with the plain picture",
            );
        }
        let verified = match oracle.as_deref_mut() {
            Some(o) => o.draw(self.canvas)?,
            None => false,
        };
        // Draw only after both motion references have been captured.
        #[cfg(sdl_presenter)]
        let top = if passes & renderer::STATS != 0 {
            self.hud.draw(self.canvas, self.feedback.as_ref())
        } else {
            0
        };
        #[cfg(not(sdl_presenter))]
        let top = 0;
        if passes & renderer::OVERLAY != 0
            && let Err(e) = self.overlay.draw(self.canvas, top, self.policy)
        {
            eprintln!("[overlay] submit graph disabled: {e}; video continues");
            self.overlay.enabled = false;
        }
        #[cfg(sdl_presenter)]
        let present = {
            let gate = self
                .feedback
                .as_ref()
                .filter(|_| passes & renderer::GATE != 0);
            if gate.is_some() {
                unsafe {
                    sdl2::sys::SDL_RenderFlush(self.canvas.raw());
                }
            }
            if let Some(sample) = &mut self.trace_sample {
                sample.prepared_us = unsafe { ml_frame_clock() };
            }
            wayland_pacing::wait_for_slot(
                gate,
                self.scheduled,
                self.swap_lead,
                &mut self.hud,
                repair.as_deref_mut(),
                frame,
                reconstructed,
                0,
                &mut start,
            )
        };
        if let Some(f) = &self.feedback {
            unsafe { ml_feedback_request(f.0.as_ptr(), id) }
        }
        #[cfg(sdl_presenter)]
        let submit = unsafe { ml_frame_clock() };
        #[cfg(all(target_os = "linux", sdl_presenter))]
        {
            self.last_swap_us = submit;
        }
        #[cfg(target_os = "linux")]
        if let Some(picture) = &mut self.local {
            picture.finish(self.canvas)?;
        }
        #[cfg(all(test, target_os = "linux"))]
        if let Some(previous) = self.readback.as_mut() {
            let pixels = self.canvas.read_pixels(None, PixelFormatEnum::RGB24)?;
            let hash = openssl::sha::sha256(&pixels);
            let changed = previous.replace(hash).is_some_and(|last| last != hash);
            println!(
                "[test-wayland] replacement frame={id} changed={}",
                u8::from(changed)
            );
        }
        #[cfg(target_os = "macos")]
        if let Some(view) = &mut self.metal {
            view.present(
                frame,
                self.canvas,
                passes & (renderer::STATS | renderer::OVERLAY) != 0,
            )?;
        } else {
            self.canvas.present();
        }
        #[cfg(not(target_os = "macos"))]
        self.canvas.present();
        if let Some(f) = &self.feedback {
            // SAFETY: borrow ends before the next window event or present.
            unsafe { ml_feedback_after_present(f.0.as_ptr()) }
        }
        #[cfg(sdl_presenter)]
        {
            if let Some(sample) = &mut self.trace_sample {
                sample.target_us = present;
                sample.submitted_us = submit;
                sample.adaptive_eligible = self.adaptive.into();
                sample.interpolated = reconstructed.into();
            }
            if let Some(repair) = &mut repair {
                repair.submitted(submit, present);
            }
            if let Some(f) = &self.feedback
                && !self.auto_feedback
            {
                unsafe { wayland_pacing::ml_feedback_commit(f.0.as_ptr(), id, submit, 0) };
            }
            let repair = repair.map_or(-1, |_| i32::from(reconstructed));
            unsafe {
                sdl_hud::ml_stats_render(ml_frame_clock(), frame.4, start, submit, 1, repair)
            };
            // A reconstructed phase has no single host capture timestamp.
            self.hud.record(id, submit, present, start, submit);
            self.hud
                .sample(id, submit, (!reconstructed).then_some(&frame.1), false);
        }
        if verified {
            oracle.unwrap().presented()
        }
        Ok(Submission::Accepted)
    }
    fn toggle_overlay(&mut self) {
        self.overlay = SubmitGraph {
            enabled: !self.overlay.enabled,
            ..Default::default()
        };
    }
    fn enable_feedback(&mut self) {
        if self.retired {
            println!("[wayland] retired timing requires an owned replacement");
            return;
        }
        WaylandFeedback::enable_logging(self.canvas.window(), &mut self.feedback);
    }
    #[cfg(all(test, target_os = "linux"))]
    fn fixture_feedback(&mut self) -> Option<wayland_lifecycle::State<'_>> {
        Some(wayland_lifecycle::State {
            tracker: &mut self.feedback,
            retired: &mut self.retired,
            readback: &mut self.readback,
        })
    }
    fn resize_feedback(&mut self) {
        #[cfg(sdl_presenter)]
        self.hud.reset();
        if let Some(f) = &self.feedback {
            // SAFETY: the renderer owns the tracker for this SDL surface.
            unsafe { ml_feedback_resize(f.0.as_ptr()) }
        }
    }
    fn suspend_feedback(&mut self) {
        #[cfg(sdl_presenter)]
        self.hud.reset();
        if let Some(f) = &self.feedback {
            // A hidden window can lose its Wayland role. End diagnostic
            // correlation permanently. Scheduled trackers reset in place.
            let diagnostic = unsafe { ml_feedback_diagnostic(f.0.as_ptr()) != 0 };
            unsafe { ml_feedback_suspend(f.0.as_ptr()) }
            if diagnostic {
                self.feedback = None;
                self.retired = true;
                println!("[wayland] feedback retired for this playback");
            }
        }
    }
    fn poll_feedback(&mut self) {
        if let Some(f) = &self.feedback {
            #[cfg(sdl_presenter)]
            self.hud.poll(f, false);
            #[cfg(not(sdl_presenter))]
            unsafe {
                ml_feedback_poll(f.0.as_ptr())
            }
        }
    }
}
// Diagnostic layer, not a pacing input. Graph heights are milliseconds
// between CPU submit calls (capped at 64), never measured scanout times.
#[derive(Default)]
pub(super) struct SubmitGraph {
    pub(super) enabled: bool,
    last: Option<Instant>,
    scale: Option<renderer::GraphScale>,
    intervals: Vec<u8>,
}
impl SubmitGraph {
    pub(super) fn record(&mut self, policy: &mut RenderPolicy) -> Result<Option<&[u8]>> {
        if !self.enabled {
            return Ok(None);
        }
        let scale = match &self.scale {
            Some(scale) => scale,
            None => {
                let bytes = policy.query(&[renderer::GRAPH])?;
                self.scale
                    .insert(renderer::GraphScale::parse(bytes).ok_or("invalid submit graph scale")?)
            }
        };
        let now = Instant::now();
        if let Some(last) = self.last.replace(now) {
            let elapsed = (now - last).as_micros().min(u128::from(u32::MAX)) as u32;
            if self.intervals.len() == 100 {
                self.intervals.remove(0);
            }
            self.intervals.push(scale.height(elapsed));
        }
        Ok(Some(&self.intervals))
    }
    fn draw(&mut self, c: &mut Canvas<Window>, top: i32, policy: &mut RenderPolicy) -> Result<()> {
        let Some(intervals) = self.record(policy)? else {
            return Ok(());
        };
        let original = c.draw_color();
        let result = (|| -> Result<()> {
            use sdl2::rect::Rect;
            c.set_draw_color(Color::RGB(15, 17, 24));
            c.fill_rect(Rect::new(8, top + 8, 204, 70))?;
            c.set_draw_color(Color::RGB(89, 177, 250));
            for (i, &v) in intervals.iter().enumerate() {
                if v > 0 {
                    c.fill_rect(Rect::new(
                        10 + 2 * i as i32,
                        top + 75 - i32::from(v),
                        2,
                        u32::from(v),
                    ))?;
                }
            }
            Ok(())
        })();
        c.set_draw_color(original);
        result
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(target_os = "linux", sdl_presenter))]
    #[test]
    fn replacing_after_decode_reserves_time_for_filter_draw_and_swap() {
        assert!(can_redraw_before_swap(10000, 13125, 120));
        assert!(!can_redraw_before_swap(10000, 13126, 120));
        assert!(can_redraw_before_swap(10000, 13126, 60));
        assert!(!can_redraw_before_swap(10000, 13125, 240));
        assert!(!can_redraw_before_swap(0, 8, 120));
        assert!(!can_redraw_before_swap(100, 99, 120));
        assert!(!can_redraw_before_swap(100, 101, 0));
    }

    #[test]
    fn render_policy_reuses_plans_only_for_matching_frame_and_pass_conditions() -> Result<()> {
        let mut policy = RenderPolicy::new("core.sdl-render")?;
        let mut frame = Frame::new(
            Vec::new(),
            FrameMeta::default(),
            Profile::H264,
            Mode::default(),
            0,
            None,
        );
        let options = || PassInputs {
            repair: true,
            feedback: true,
            overlay: true,
            ..Default::default()
        };
        let generated = renderer::GATE | renderer::OVERLAY;
        assert_eq!(policy.passes(&frame, options())?, generated);
        frame.1.reassembled_us = 1;
        assert_eq!(
            policy.passes(&frame, options())?,
            generated | renderer::REPAIR
        );
        assert_eq!(
            policy.passes(
                &frame,
                PassInputs {
                    verify: true,
                    auto_feedback: true,
                    overlay: false,
                    stats: true,
                    ..options()
                }
            )?,
            renderer::STATS
        );
        // A trusted display role is fixed for the session. Inject an
        // incompatible one here to catch an unnecessary second worker call.
        policy.worker = Builtin::new("core.grayscale")?;
        frame.1.reassembled_us = 0;
        assert_eq!(policy.passes(&frame, options())?, generated);
        assert!(policy.passes(&frame, PassInputs::default()).is_err());
        Ok(())
    }

    #[test]
    fn submit_graph_fetches_one_scale_and_keeps_the_latest_hundred_bars() {
        let mut policy = RenderPolicy::new("core.sdl-render").unwrap();
        let mut graph = SubmitGraph::default();
        assert!(graph.record(&mut policy).unwrap().is_none());
        assert!(graph.scale.is_none());
        graph.enabled = true;
        assert!(graph.record(&mut policy).unwrap().unwrap().is_empty());
        // A second query would fail. DXGI doesn't implement the SDL graph.
        let mut other = RenderPolicy::new("core.dxgi-render").unwrap();
        graph.intervals.extend([1, 2]);
        for _ in 0..99 {
            graph.last = Some(Instant::now() - std::time::Duration::from_millis(100));
            graph.record(&mut other).unwrap();
        }
        assert_eq!(graph.intervals.len(), 100);
        assert_eq!(graph.intervals[0], 2);
        assert_eq!(graph.intervals[1..], [64; 99]);
    }

    #[test]
    fn grayscale_preserves_luma_and_neutralizes_both_planes() {
        let mut f = Frame::new(
            vec![19; FRAME_BYTES],
            Default::default(),
            Profile::H264,
            Mode::default(),
            0,
            None,
        );
        Grayscale::new(100).unwrap().apply(&mut f).unwrap();
        assert!(f.0[..LUMA_BYTES].iter().all(|&v| v == 19));
        assert!(f.0[LUMA_BYTES..].iter().all(|&v| v == 128));
    }

    #[test]
    fn grayscale_blends_chroma_on_odd_sized_ten_bit_and_full_color_frames() {
        let mode = Mode {
            width: 3,
            height: 3,
            fps: 60,
        };
        for format in ["hevc10", "hevc10-444", "h264", "h264-444"] {
            let profile = Profile::parse(format).unwrap();
            let depth = if profile.ten() { 2 } else { 1 };
            let mut f = Frame::new(
                vec![0; profile.size(mode)],
                Default::default(),
                profile,
                mode,
                0,
                None,
            );
            let (y, uv) = f.0.split_at_mut(mode.pixels() * depth);
            y.fill(2);
            for sample in uv.chunks_mut(depth) {
                sample[0] = 42;
            }
            let original = f.0.clone();
            Grayscale::new(0).unwrap().apply(&mut f).unwrap();
            assert_eq!(f.0, original);
            Grayscale::new(50).unwrap().apply(&mut f).unwrap();
            let (y, uv) = f.0.split_at(mode.pixels() * depth);
            assert!(y.iter().all(|&v| v == 2));
            if profile.ten() {
                assert!(
                    uv.as_chunks::<2>()
                        .0
                        .iter()
                        .all(|v| u16::from_le_bytes(*v) == 277)
                );
            } else {
                assert!(uv.iter().all(|&v| v == 85));
            }
        }
    }
}
