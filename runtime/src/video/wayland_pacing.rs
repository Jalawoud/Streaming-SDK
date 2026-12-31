// SDL and Vulkan pacing. The request owns the plugin until all presenter callbacks retire.
use super::{pacing_plugin::PacingPlugin, *};

pub(super) struct Request {
    #[cfg(target_os = "linux")]
    pub profile: Profile,
    pub presentation: Option<Presentation>,
    pub vrr: Option<VrrSettings>,
    pub ullm: bool,
    pub plugin: Option<crate::plugins::packaged::Arranged>,
    /// Outlives every tracker opened from this request.
    pub loaded: std::cell::RefCell<Option<PacingPlugin>>,
}

unsafe extern "C" {
    fn ml_x11_pacing_open(
        hz: i32,
        fps: i32,
        vsync: i32,
        pacing: i32,
        vrr: *const i32,
        fixed_budget: i32,
        table: *const c_void,
    ) -> *mut c_void;
    fn ml_feedback_schedule(
        tracker: *mut c_void,
        hz: i32,
        fps: i32,
        ullm: i32,
        pacing: i32,
        vrr: *const i32,
        fixed_budget: i32,
        stack: *mut c_void,
        table: *const c_void,
    ) -> i32;
    pub(super) fn ml_feedback_plan(
        tracker: *mut c_void,
        meta: *const FrameMeta,
        decoded: u64,
        start: u64,
        target: u64,
        period: u32,
        phase: u32,
        reconstructed: i32,
        overlap: u64,
    ) -> u64;
    fn ml_feedback_release(
        tracker: *mut c_void,
        target: u64,
        now: u64,
        lead: u64,
        earliest: u64,
        minimum: u64,
    ) -> u64;
    pub(super) fn ml_feedback_commit(tracker: *mut c_void, id: u64, submit: u64, ready: u64);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SwapTiming {
    Unmanaged,
    Deadlines,
    Adaptive,
}

pub(super) const SUBMIT_LEAD_US: u64 = 1600;

// With one source picture per fixed refresh the EGL swap already waits
// for the preceding compositor callback. Leave room for that second wait
// before the same deadline. Never move by more than one submission lead
// or issue a fixed request more than half a refresh in advance.
fn egl_lead(timing: SwapTiming, interval: i32, fps: i32, hz: i32) -> u64 {
    if timing == SwapTiming::Deadlines && interval == 1 && fps > 0 && fps == hz {
        (500_000 / hz as u64).clamp(SUBMIT_LEAD_US, 2 * SUBMIT_LEAD_US)
    } else {
        SUBMIT_LEAD_US
    }
}

impl Request {
    pub fn requested(&self) -> bool {
        self.ullm
            || self.vrr.is_some_and(|v| v.0[0] == 1)
            || self.presentation.is_some_and(|p| p.pacing && p.vsync)
    }

    pub fn vsync_requested(&self, driver: &str) -> bool {
        matches!(driver, "wayland" | "x11" | "cocoa" | "android")
            && self.presentation.is_some_and(|p| p.vsync)
    }

    fn swap_interval(&self, driver: &str, gl: bool, timing: SwapTiming) -> Option<i32> {
        let feedback = timing != SwapTiming::Unmanaged;
        let configure_gl =
            gl && (self.presentation.is_some() || self.ullm || driver == "x11" && feedback);
        let native = matches!(driver, "cocoa" | "android") && self.presentation.is_some();
        if !configure_gl && !native && !self.vsync_requested(driver) {
            return None;
        }
        // A fixed policy proposes CPU deadlines. Unless one-pending admission
        // is active, nothing stops a late burst from replacing queued frames.
        // Keep the requested EGL interval there. Adaptive and one-pending modes
        // already control delivery and must not wait for an extra frame callback.
        let managed =
            driver == "wayland" && feedback && (self.ullm || timing == SwapTiming::Adaptive);
        Some(i32::from(
            !managed && self.presentation.unwrap_or_default().vsync,
        ))
    }

    pub fn open(
        &self,
        canvas: &mut Canvas<Window>,
        mode: Mode,
    ) -> Result<(Option<WaylandFeedback>, bool, bool, u64)> {
        let (feedback, scheduled, adaptive) = self.tracker(canvas.window(), mode)?;
        let mut swap_lead = SUBMIT_LEAD_US;
        let driver = canvas.window().subsystem().current_video_driver();
        let renderer = canvas.info().name;
        let timing = match (feedback.is_some(), adaptive) {
            (false, _) => SwapTiming::Unmanaged,
            (true, false) => SwapTiming::Deadlines,
            (true, true) => SwapTiming::Adaptive,
        };
        if let Some(interval) = self.swap_interval(driver, renderer == "opengl", timing) {
            if unsafe { sdl2::sys::SDL_RenderSetVSync(canvas.raw(), interval) } != 0 {
                eprintln!(
                    "[display] {renderer} could not set swap interval {interval}: {}",
                    sdl2::get_error()
                );
            } else {
                println!("[display] {renderer} accepted SDL swap interval {interval}");
                if driver == "wayland" && renderer == "opengl" && !scheduled {
                    let window = canvas.window();
                    let hz = window
                        .display_index()
                        .ok()
                        .and_then(|d| window.subsystem().current_display_mode(d).ok())
                        .map_or(0, |m| m.refresh_rate);
                    swap_lead = egl_lead(timing, interval, mode.fps, hz);
                }
            }
        }
        Ok((feedback, scheduled, adaptive, swap_lead))
    }

    /// Both presenters use the same policy. Only Wayland can set scheduled
    /// mode, which requires a compositor feedback queue for admission.
    pub fn tracker(
        &self,
        window: &Window,
        mode: Mode,
    ) -> Result<(Option<WaylandFeedback>, bool, bool)> {
        let driver = window.subsystem().current_video_driver();
        if !self.requested() || !matches!(driver, "wayland" | "x11" | "cocoa" | "android") {
            return Ok((None, false, false));
        }
        let options = self.presentation.unwrap_or_default();
        let hz = window
            .display_index()
            .ok()
            .and_then(|i| window.subsystem().current_display_mode(i).ok())
            .map_or(0, |m| m.refresh_rate);
        let settings = self.vrr.map_or([0; 6], |v| v.for_stream(mode.fps));
        let fixed_budget = self.vrr.is_some_and(VrrSettings::fixed_budget);
        let mut plugin = self.loaded.borrow_mut();
        if plugin.is_none()
            && let Some(selected) = &self.plugin
        {
            let load = || PacingPlugin::load(selected);
            #[cfg(target_os = "linux")]
            let loaded = crate::plugins::sdk_worker::with_pacing_profile(self.profile, load);
            #[cfg(not(target_os = "linux"))]
            let loaded = load();
            *plugin = loaded
                .map_err(|e| {
                    crate::incident::warn(
                        "pacing.load",
                        "Pacing plugin unavailable",
                        e,
                        "Continuing without adaptive frame pacing",
                    )
                })
                .ok();
        }
        // The X11 planner uses the frame clock and CPU submission timestamps
        // only. It has no Xlib dependency and never synthesizes display events.
        if driver != "wayland" {
            let label = if driver == "x11" { "X11" } else { driver };
            let Some(policy) = plugin.as_mut() else {
                return Ok((None, false, false));
            };
            // Some window systems advertise a refresh of zero. Use the
            // stream cadence as a fixed planning reference in that case.
            let reference = if (20..=1000).contains(&hz) {
                hz
            } else {
                eprintln!(
                    "[pacing] {label} refresh unavailable, using stream cadence for fixed deadlines"
                );
                mode.fps
            };
            let ptr = unsafe {
                ml_x11_pacing_open(
                    reference,
                    mode.fps,
                    options.vsync.into(),
                    options.pacing.into(),
                    settings.as_ptr(),
                    fixed_budget.into(),
                    policy.table(),
                )
            };
            policy.check("");
            let Some(tracker) = NonNull::new(ptr).map(WaylandFeedback) else {
                crate::incident::warn(
                    "pacing.open",
                    &format!("{label} pacing plugin refused this mode"),
                    "Could not open a submission policy",
                    "Continuing with standard presentation",
                );
                return Ok((None, false, false));
            };
            let adaptive = settings[0] != 0 && mode.fps < reference;
            eprintln!(
                "[pacing] {label} submission deadlines, {} FPS, adaptive={adaptive}, no display feedback",
                mode.fps
            );
            return Ok((Some(tracker), false, adaptive));
        }
        let Some(ptr) = NonNull::new(unsafe { ml_feedback_open(window.raw().cast(), 1) }) else {
            return Ok((None, false, false));
        };
        let tracker = WaylandFeedback(ptr);
        let active = unsafe {
            ml_feedback_schedule(
                ptr.as_ptr(),
                hz,
                mode.fps,
                self.ullm.into(),
                options.pacing.into(),
                settings.as_ptr(),
                fixed_budget.into(),
                plugin
                    .as_ref()
                    .map_or(std::ptr::null_mut(), PacingPlugin::stack),
                plugin
                    .as_ref()
                    .map_or(std::ptr::null(), PacingPlugin::table),
            )
        };
        if let Some(plugin) = &mut *plugin {
            plugin.check("");
        }
        Ok((
            (active != 0).then_some(tracker),
            active != 0 && self.ullm,
            active == 2,
        ))
    }
}

// Keep the fine wait inside the requested hold. An early sleep return
// or a stationary/backwards clock must not turn it into a busy wait.
const FINE_WAIT_US: u64 = 100;
fn finish_hold(release: u64, mut clock: impl FnMut() -> u64) {
    let mut last = clock();
    let mut stalled = 0;
    while last < release && release - last <= FINE_WAIT_US && stalled < 64 {
        std::hint::spin_loop();
        let now = clock();
        if now < last {
            break;
        }
        stalled = if now == last { stalled + 1 } else { 0 };
        last = now;
    }
}

// Both presenters issue GPU work before this single admission wait. A repair
// proposal can also schedule a slot without a Wayland timing provider.
pub(super) fn wait_for_slot(
    gate: Option<&WaylandFeedback>,
    scheduled: bool,
    swap_lead: u64,
    hud: &mut sdl_hud::Hud,
    repair: Option<&mut smoothing::Smoothing>,
    frame: &Frame,
    reconstructed: bool,
    minimum: u64,
    start: &mut u64,
) -> u64 {
    let (plan, period, phase, lead, earliest) =
        repair.as_ref().map_or((0, 0, 0, swap_lead, 0), |r| {
            (r.target, r.period, r.phase, r.lead, r.earliest)
        });
    let mut target = plan;
    if let Some(f) = gate {
        target = unsafe {
            ml_feedback_plan(
                f.0.as_ptr(),
                &frame.1,
                frame.4,
                *start,
                target,
                period,
                phase,
                reconstructed.into(),
                repair.as_ref().map_or(0, |r| r.overlap),
            )
        };
    }
    let before = unsafe { ml_frame_clock() };
    if scheduled && let Some(f) = gate {
        hud.poll(f, true);
    }
    let now = unsafe { ml_frame_clock() };
    // Adjust this WSI request, not the source clock used by the next FSR slot.
    let present = if scheduled && let Some(f) = gate {
        unsafe { ml_feedback_release(f.0.as_ptr(), target, now, lead, earliest, minimum) }
    } else {
        target
    };
    let release = present.saturating_sub(lead);
    let paced = period != 0 && target == plan && plan != 0;
    if release > now {
        // Only finish an existing, accepted repair hold on the monotonic
        // clock. A scheduler wakeup can consume most of a 250 us tolerance.
        let fine = if paced || (minimum != 0 && present == minimum) {
            FINE_WAIT_US
        } else {
            0
        };
        let sleep = (release - now).saturating_sub(fine);
        if sleep != 0 {
            thread::sleep(Duration::from_micros(sleep));
        }
        if fine != 0 {
            finish_hold(release, || unsafe { ml_frame_clock() });
        }
    }
    let after = unsafe { ml_frame_clock() };
    if let Some(repair) = repair {
        if paced && release > now {
            repair.hold = now..release.min(after);
        }
        repair.target = target;
    }
    *start += after.saturating_sub(before);
    present
}

#[cfg(test)]
#[test]
fn matching_fixed_egl_swap_has_bounded_lead_only_with_interval_one() {
    use SwapTiming::*;
    assert_eq!(egl_lead(Deadlines, 1, 120, 120), 3200);
    assert_eq!(egl_lead(Deadlines, 1, 240, 240), 2083);
    assert_eq!(egl_lead(Deadlines, 1, 480, 480), SUBMIT_LEAD_US);
    for (kind, interval, fps, hz) in [
        (Deadlines, 0, 120, 120),
        (Adaptive, 1, 120, 120),
        (Unmanaged, 1, 120, 120),
        (Deadlines, 1, 60, 120),
        (Deadlines, 1, 120, 60),
        (Deadlines, 1, 0, 0),
    ] {
        assert_eq!(egl_lead(kind, interval, fps, hz), SUBMIT_LEAD_US);
    }
}

#[cfg(test)]
#[test]
fn explicit_vsync_is_independent_of_plugin_pacing() {
    use SwapTiming::*;
    let mut request = Request {
        #[cfg(target_os = "linux")]
        profile: Profile::H264,
        presentation: None,
        vrr: None,
        ullm: false,
        plugin: None,
        loaded: Default::default(),
    };
    assert!(!request.vsync_requested("x11"));
    assert_eq!(request.swap_interval("x11", false, Unmanaged), None);
    for pacing in [true, false] {
        request.presentation = Some(Presentation {
            vsync: true,
            pacing,
            ..Default::default()
        });
        assert_eq!(request.requested(), pacing);
        for driver in ["x11", "wayland", "cocoa", "android"] {
            assert!(request.vsync_requested(driver));
            assert_eq!(request.swap_interval(driver, true, Unmanaged), Some(1));
            assert_eq!(request.swap_interval(driver, false, Unmanaged), Some(1));
            assert_eq!(request.swap_interval(driver, true, Deadlines), Some(1));
        }
        for driver in ["x11", "cocoa", "android"] {
            assert_eq!(request.swap_interval(driver, true, Adaptive), Some(1));
        }
        assert_eq!(request.swap_interval("wayland", true, Adaptive), Some(0));
        request.ullm = true;
        assert_eq!(request.swap_interval("wayland", true, Deadlines), Some(0));
        // Opening a tracker can fail even when one-pending was requested.
        assert_eq!(request.swap_interval("wayland", true, Unmanaged), Some(1));
        request.ullm = false;
        assert!(!request.vsync_requested("dummy"));
        assert_eq!(request.swap_interval("dummy", false, Unmanaged), None);
        request.presentation = Some(Presentation {
            vsync: false,
            pacing,
            ..Default::default()
        });
        assert!(!request.vsync_requested("x11"));
        assert_eq!(request.swap_interval("wayland", true, Deadlines), Some(0));
        assert_eq!(request.swap_interval("x11", true, Unmanaged), Some(0));
        for driver in ["cocoa", "android"] {
            assert_eq!(request.swap_interval(driver, false, Deadlines), Some(0));
        }
    }
}

#[cfg(test)]
#[test]
fn fine_wait_stops_at_deadline_and_on_bad_clocks() {
    let mut now = 900;
    finish_hold(1000, || {
        now += 1;
        now
    });
    assert_eq!(now, 1000);
    for (start, step, reads) in [(800, 0, 1), (1001, 0, 1), (990, 0, 65), (990, 1, 2)] {
        let mut count = 0;
        finish_hold(1000, || {
            count += 1;
            assert!(count <= reads);
            start - count * step
        });
        assert_eq!(count, reads);
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn x11_plans_submissions_without_wayland_or_synthetic_flips() -> Result<()> {
    // Also exercise the native branch built on minimal X11-only systems.
    use std::process::Command;
    let tmp = tempfile::tempdir()?;
    let exe = tmp.path().join("pacing");
    assert!(
        Command::new("cc")
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args([
                "-std=c11",
                "-Wall",
                "-Wextra",
                "-Werror",
                "native/tests/x11_pacing.c",
                "-o"
            ])
            .arg(&exe)
            .status()?
            .success()
    );
    assert!(Command::new(exe).status()?.success());
    Ok(())
}
