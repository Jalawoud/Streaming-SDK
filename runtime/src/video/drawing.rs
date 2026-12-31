//! The video-draw/1 and video-source/1 plugins of one session, for a presenter
//! that consumes DrawInputs. Knows no graphics API and never presents.
#[cfg(sdl_presenter)]
pub(crate) mod gl;
use super::*;
use crate::desktop::{Panel, provider::Viewport};
use crate::plugins::native::{
    Factories, Plugins, VideoDraw, VideoSource,
    draw::{EffectFn, EffectPlan, LayerFn, Load, SourceFn},
};
#[cfg(sdl_presenter)]
pub(super) use gl::GlDrawing;
use std::{collections::BTreeMap, ffi::c_char};

// Shared input layout for the platform compositors.
#[repr(C)]
struct EffectInput {
    context: *mut c_void,
    id: *const c_char,
    run: Option<EffectFn>,
    flags: u32,
    result: i32,
    cpu_us: u64,
    gpu_us: u64,
}
#[repr(C)]
struct LayerInput {
    context: *mut c_void,
    id: *const c_char,
    run: LayerFn,
    flags: u32,
    raise: u32,
    result: i32,
    shown: u32,
    order: u32,
    area: [f32; 4],
    cpu_us: u64,
    gpu_us: u64,
}
#[repr(C)]
struct SourceInput {
    context: *mut c_void,
    read: SourceFn,
    name: *const c_char,
    result: i32,
}
#[repr(C)]
pub(super) struct DrawInputs {
    effect: EffectInput,
    view: Viewport,
    shown: Viewport,
    layer: *mut LayerInput,
    source: *mut SourceInput,
    moves: u32,
    layers: u32,
    sources: u32,
    ran: u32,
    plan: EffectPlan,
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(
    size_of::<EffectInput>() == 48
        && size_of::<LayerInput>() == 80
        && size_of::<SourceInput>() == 32
        && size_of::<DrawInputs>() == 160
);
const MAX_LAYERS: usize = 16; // STREAMING_MAX_DRAWS
const MAX_SOURCES: usize = 8; // STREAMING_MAX_SOURCES

// Counts come from the compositor's results, not the requested plugins.
// A retained visible layer need not change on every picture.
#[derive(Default)]
struct DrawCounts {
    effects: u64,
    layers: u64,
    visible: u64,
    // Distinguish startup before a layer appears from a gap during playback.
    visible_tail: u64,
    repaints: u64,
    max_cpu_us: u64,
}

impl DrawCounts {
    fn layer(&mut self, result: i32, area: [f32; 4], cpu_us: u64) {
        self.layers += 1;
        if (0..=1).contains(&result) && area[2] > 0. && area[3] > 0. {
            self.visible += 1;
            self.visible_tail += 1;
            self.repaints += u64::from(result == 1);
        } else {
            self.visible_tail = 0;
        }
        self.max_cpu_us = self.max_cpu_us.max(cpu_us);
    }
}

// Several providers can contribute to one numerical shader pass. The
// compositor reports a single result, never one effect callback per plan.
#[derive(Default)]
struct CompositorCounts {
    bindings: BTreeMap<String, DrawCounts>,
    plans: u64,
    sharp: u64,
    deband: u64,
    dither: u64,
}

impl CompositorCounts {
    fn applied(&mut self, plan: EffectPlan) {
        self.plans += 1;
        self.sharp += u64::from(plan.scale != 0);
        self.deband += u64::from(plan.deband != 0);
        self.dither += u64::from(plan.dither != 0);
    }
}

/// The video-draw/1 and video-source/1 plugins of one session.
pub(super) struct Drawing {
    draws: Plugins<VideoDraw>,
    sources: Plugins<VideoSource>,
    load: BTreeMap<String, Load>,
    counts: Option<CompositorCounts>,
    // Longer than this, and a plugin is eating the time that pacing needs to
    // hit its deadline.
    budget_us: u64,
    pub viewport: Option<Viewport>,
    pub panels: Vec<Panel>, // topmost first
    #[cfg(test)]
    layer_stats: (usize, usize), // visible layers, repaints
    #[cfg(test)]
    callback_times: [u64; 3],
    #[cfg(test)]
    effect_result: i32,
    pub raise: Option<String>,
    /// A failed plugin may own resources referenced by an earlier GPU submission.
    /// The Vulkan presenter retires that work before its close callback runs.
    #[cfg(linux_pyrowave)]
    pub before_close: Option<Box<dyn Fn()>>,
}
impl Drawing {
    #[cfg(target_os = "macos")]
    pub(super) fn metal_input(&self, channel: NonNull<c_void>) -> bool {
        unsafe extern "C" {
            fn streaming_apple_pair(ctx: *mut c_void, run: EffectFn, channel: *mut c_void) -> bool;
        }
        let Some((i, run, 0)) = self.draws.effect() else {
            return false;
        };
        if self
            .draws
            .layers()
            .any(|(j, _)| self.draws[j].wants_picture() != 0)
        {
            return false;
        }
        // SAFETY: only compared for identity against the current broker channel.
        unsafe { streaming_apple_pair(self.draws[i].context(), run, channel.as_ptr()) }
    }

    #[cfg(any(windows, all(test, target_os = "linux")))]
    pub fn open(
        draws: Factories<VideoDraw>,
        sources: Factories<VideoSource>,
        mode: Mode,
        profile: Profile,
        device: NonNull<c_void>,
    ) -> Result<Self> {
        Self::open_backend(
            draws,
            sources,
            mode,
            profile,
            device,
            crate::plugins::native::draw::D3D11,
        )
    }

    pub fn open_backend(
        draws: Factories<VideoDraw>,
        sources: Factories<VideoSource>,
        mode: Mode,
        profile: Profile,
        device: NonNull<c_void>,
        backend: u32,
    ) -> Result<Self> {
        let draws = draws.draw(mode, profile, device, backend)?;
        // All drawing providers can decline this particular graphics API.
        // Only effects with a frame callback and layers can use source
        // images. Plans and viewport-only providers never start capture.
        let sources = if draws.effect().is_some() || draws.layers().next().is_some() {
            sources.source(mode, profile, device, backend)?
        } else {
            Plugins::default()
        };
        let mut out = Self {
            draws,
            sources,
            load: Default::default(),
            counts: None,
            budget_us: 250_000 / mode.fps.max(1) as u64,
            viewport: None,
            panels: vec![],
            #[cfg(test)]
            layer_stats: (0, 0),
            #[cfg(test)]
            callback_times: [0; 3],
            #[cfg(test)]
            effect_result: 0,
            raise: None,
            #[cfg(linux_pyrowave)]
            before_close: None,
        };
        let spare: Vec<_> = out
            .draws
            .layers()
            .skip(MAX_LAYERS)
            .map(|(i, _)| i)
            .collect();
        for i in spare.into_iter().rev() {
            out.drop_draw(i, &format!("more than {MAX_LAYERS} layers"));
        }
        let spare: Vec<_> = out.sources.running().skip(MAX_SOURCES).collect();
        for i in spare.into_iter().rev() {
            out.drop_source(i, &format!("more than {MAX_SOURCES} sources"));
        }
        Ok(out)
    }
    #[cfg(sdl_presenter)]
    pub fn is_empty(&self) -> bool {
        self.draws.running().next().is_none()
    }
    #[cfg(windows)]
    pub(super) fn prepare_effect(&mut self, prepare: impl FnOnce() -> bool) {
        if self.draws.effect_plan().is_some() && !prepare() {
            self.drop_plans("unable to prepare the D3D11 effect shader");
        }
    }
    // The presenter lost the shared sampling pass. Leave unrelated layers
    // and viewports active. Revoking a single provider is handled separately.
    #[cfg(any(windows, sdl_presenter))]
    fn drop_plans(&mut self, reason: &str) {
        while let Some((index, _)) = self.draws.effect_plan() {
            self.drop_draw(index, reason);
        }
    }
    fn drop_draw(&mut self, i: usize, reason: &str) {
        crate::incident::warn(
            "video.draw.frame",
            "Draw plugin turned off",
            format!("{}: {reason}", self.draws[i].id()),
            "Continuing without this plugin",
        );
        #[cfg(linux_pyrowave)]
        if let Some(retire) = &self.before_close {
            retire();
        }
        #[cfg(all(sdl_controllers, any(target_os = "linux", windows)))]
        self.draws[i].retire_menu();
        self.draws.turn_off(i);
    }
    fn drop_source(&mut self, i: usize, reason: &str) {
        crate::incident::warn(
            "video.source.frame",
            "Source plugin turned off",
            format!("{}: {reason}", self.sources[i].id()),
            "Continuing without this source",
        );
        #[cfg(linux_pyrowave)]
        if let Some(retire) = &self.before_close {
            retire();
        }
        self.sources.turn_off(i);
    }

    #[cfg(streaming_media)]
    pub(super) fn start_counts(&mut self) {
        self.counts = Some(CompositorCounts {
            bindings: self
                .draws
                .running()
                .map(|i| (self.draws[i].id().to_owned(), DrawCounts::default()))
                .collect(),
            ..Default::default()
        });
    }

    #[cfg(all(test, target_os = "linux", streaming_media))]
    pub(super) fn measured_plans(&self) -> (u64, u64, u64, u64) {
        let c = self.counts.as_ref().unwrap();
        (c.plans, c.sharp, c.deband, c.dither)
    }

    #[cfg(streaming_media)]
    pub(super) fn report_counts(&mut self, source: &'static str) {
        if let Some(counts) = self.counts.take() {
            println!(
                "{source} effect plans: applied={} sharp={} deband={} dither={}",
                counts.plans, counts.sharp, counts.deband, counts.dither
            );
            for (id, c) in counts.bindings {
                println!(
                    "{source} draw: {id} effects={} layers={} visible={} repaints={} max_cpu_us={} visible_tail={}",
                    c.effects, c.layers, c.visible, c.repaints, c.max_cpu_us, c.visible_tail
                );
            }
        }
    }

    /// Lend everything to one submit, then act on what each plugin reported.
    pub fn around(&mut self, submit: impl FnOnce(*mut DrawInputs) -> i32) -> i32 {
        let view = loop {
            match self.draws.viewport() {
                Ok(v) => break v,
                Err((i, reason)) => self.drop_draw(i, &reason),
            }
        };
        let effect = self.draws.effect();
        let plan = self.draws.effect_plan();
        let which: Vec<_> = self.draws.layers().collect();
        let mut layers: Vec<_> = which
            .iter()
            .map(|&(i, run)| {
                let p = &self.draws[i];
                LayerInput {
                    context: p.context(),
                    id: p.native_id(),
                    run,
                    flags: p.wants_picture(),
                    raise: (self.raise.as_deref() == Some(p.name())).into(),
                    result: 0,
                    shown: 0,
                    order: 0,
                    area: [0.; 4],
                    cpu_us: 0,
                    gpu_us: 0,
                }
            })
            .collect();
        let used: Vec<_> = self.sources.running().collect();
        let mut sources: Vec<_> = used
            .iter()
            .map(|&i| {
                let (context, read) = self.sources[i].callback();
                SourceInput {
                    context,
                    read,
                    name: self.sources[i].name().as_ptr(),
                    result: 0,
                }
            })
            .collect();
        let mut inputs = DrawInputs {
            effect: EffectInput {
                context: effect.map_or(std::ptr::null_mut(), |(i, ..)| self.draws[i].context()),
                id: effect.map_or(std::ptr::null(), |(i, ..)| self.draws[i].native_id()),
                run: effect.map(|(_, run, _)| run),
                flags: effect.map_or(0, |(.., images)| images),
                result: 0,
                cpu_us: 0,
                gpu_us: 0,
            },
            view,
            shown: view,
            layer: layers.as_mut_ptr(),
            source: sources.as_mut_ptr(),
            moves: (view != Viewport::default()).into(),
            layers: layers.len() as u32,
            sources: sources.len() as u32,
            ran: 0,
            plan: plan.map_or_else(EffectPlan::default, |(_, value)| value),
        };
        let hr = submit(&mut inputs);
        if inputs.ran == 0 {
            return hr;
        }

        self.raise = None;
        self.viewport = (inputs.moves != 0).then_some(inputs.shown);
        if let Some(benchmark) = &mut self.counts {
            // Vulkan and D3D report numerical plan completion here. GL
            // applies it earlier, during the planar upload.
            if inputs.effect.result == 1
                && let Some((_, applied)) = plan
            {
                benchmark.applied(applied);
            }
            let counts = &mut benchmark.bindings;
            if let Some((i, ..)) = effect
                && let Some(c) = counts.get_mut(self.draws[i].id())
            {
                c.effects += u64::from(inputs.effect.result == 1);
                c.max_cpu_us = c.max_cpu_us.max(inputs.effect.cpu_us);
            }
            for (l, (i, _)) in layers.iter().zip(&which) {
                if let Some(c) = counts.get_mut(self.draws[*i].id()) {
                    c.layer(l.result, l.area, l.cpu_us);
                }
            }
        }
        #[cfg(test)]
        {
            self.effect_result = inputs.effect.result;
            self.callback_times = [
                inputs.effect.cpu_us,
                layers.first().map_or(0, |l| l.cpu_us),
                layers.get(1).map_or(0, |l| l.cpu_us),
            ];
            let visible = layers.iter().filter(|l| l.area[2] > 0. && l.area[3] > 0.);
            self.layer_stats = (
                visible.clone().count(),
                visible.filter(|l| l.result == 1).count(),
            );
        }
        layers
            .iter()
            .zip(&which)
            .for_each(|(l, (i, _))| self.slow(*i, l.cpu_us, l.gpu_us));
        if let Some((i, ..)) = effect {
            #[cfg(target_os = "macos")]
            if std::env::var_os("STREAMING_DRAW_TIMINGS").is_some() {
                eprintln!(
                    "[draw] effect result={} cpu_us={}",
                    inputs.effect.result, inputs.effect.cpu_us
                );
            }
            self.slow(i, inputs.effect.cpu_us, inputs.effect.gpu_us);
        }
        let mut panels: Vec<_> = layers
            .iter()
            .zip(&which)
            .filter(|(l, _)| l.shown & 3 != 0)
            .map(|(l, (i, _))| {
                (
                    l.order,
                    Panel {
                        name: self.draws[*i].name().into(),
                        image: self.draws[*i].overlay_image(),
                        area: l.area,
                        pointer: l.shown & 1 != 0,
                        focus: l.shown & 2 != 0,
                    },
                )
            })
            .collect();
        panels.sort_by_key(|(order, _)| std::cmp::Reverse(*order));
        self.panels = panels.into_iter().map(|(_, p)| p).collect();

        // From the back, since turning one off moves the ones after it.
        let mut failed: Vec<_> = layers
            .iter()
            .zip(&which)
            .map(|(l, (i, _))| (*i, "layer", l.result))
            .chain(effect.map(|(i, ..)| (i, "effect", inputs.effect.result)))
            .chain(plan.map(|(i, ..)| (i, "effect plan", inputs.effect.result)))
            .filter(|(.., result)| !(0..=1).contains(result))
            .collect();
        failed.sort_by_key(|(i, ..)| std::cmp::Reverse(*i));
        failed.dedup_by_key(|(i, ..)| *i);
        for (i, what, result) in failed {
            self.drop_draw(i, &format!("{what} returned {result}"));
        }
        for (s, i) in sources.iter().zip(&used).rev() {
            if !(0..=1).contains(&s.result) {
                self.drop_source(*i, &format!("read returned {}", s.result));
            }
        }
        hr
    }

    /// Say which plugin is slow once, instead of leaving the user with uneven
    /// frame times and no lead.
    fn slow(&mut self, i: usize, cpu: u64, gpu: u64) {
        let id = self.draws[i].id();
        if !self.load.contains_key(id) {
            self.load.insert(id.into(), Load::default());
        }
        let isolated = self.draws[i].overlay_image().is_some();
        if self
            .load
            .get_mut(id)
            .unwrap()
            .add(cpu, gpu, self.budget_us, isolated)
        {
            crate::incident::warn(
                "video.draw.slow",
                "Draw plugin is slow",
                format!(
                    "{id} callback took {cpu} us, GPU interval {gpu} us, warning threshold {} us",
                    self.budget_us
                ),
                "Frame pacing may suffer while it is on",
            );
        }
    }
    pub fn reset(&mut self) {
        self.draws.reset();
        self.sources.reset();
        self.viewport = None;
        self.panels.clear();
        self.raise = None;
    }
    pub fn can_redraw(&self) -> bool {
        self.draws.running().any(|i| self.draws[i].can_redraw())
    }
    pub fn redraw(&mut self, now: u64) -> bool {
        let mut wanted = self.raise.is_some();
        for i in self.draws.running().collect::<Vec<_>>().into_iter().rev() {
            match self.draws[i].redraw(now) {
                Ok(yes) => wanted |= yes,
                Err(e) => self.drop_draw(i, &e.to_string()),
            }
        }
        wanted
    }
}

#[test]
fn benchmark_separates_retained_layers_repaints_and_hidden_frames() {
    let mut counts = DrawCounts::default();
    let area = [0., 0., 0.5, 1.];
    counts.layer(1, area, 50);
    counts.layer(0, area, 15);
    assert_eq!(counts.visible_tail, 2);
    counts.layer(1, [0.; 4], 5);
    assert_eq!(counts.visible_tail, 0);
    counts.layer(1, area, 15);
    assert_eq!(counts.visible_tail, 1);
    counts.layer(-1, area, 10);
    assert_eq!(counts.visible_tail, 0);
    assert_eq!(
        (
            counts.layers,
            counts.visible,
            counts.repaints,
            counts.max_cpu_us
        ),
        (5, 3, 2, 50)
    );
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::plugins::packaged::{EFFECT, PLACE, Slot, VIEW};
    use std::path::Path;

    fn add(
        root: &Path,
        name: &str,
        claims: &[&str],
        supports: &str,
        build: &[&str],
        dependencies: bool,
    ) {
        let mut binding = serde_json::json!({"id":format!("core.video-draw.{name}"), "name":name, "version":"1.0.0",
            "contract":"video-draw/1", "claims":claims});
        if dependencies {
            binding["source"] = serde_json::json!(format!("https://github.com/example/{name}"));
            binding["claims"] = claims
                .iter()
                .map(|key| (key.to_string(), serde_json::json!("stackable")))
                .collect::<serde_json::Map<_, _>>()
                .into();
            if !supports.is_empty() {
                binding["optionalDependencies"] =
                    serde_json::json!({format!("https://github.com/example/{supports}"):"^1"});
            }
        } else if !supports.is_empty() {
            binding["supports"] = serde_json::json!({format!("core.video-draw.{supports}"):"^1"});
        }
        std::fs::write(
            root.join(format!("video-draw.{name}.json")),
            binding.to_string(),
        )
        .unwrap();
        assert!(
            std::process::Command::new("cc")
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .args([
                    "-std=c11",
                    "-fPIC",
                    "-Wall",
                    "-Wextra",
                    "-Werror",
                    "-shared",
                    "-Inative",
                    "native/tests/draw_set.c"
                ])
                .arg(format!("-DNAME=\"{name}\""))
                .args(build)
                .arg("-o")
                .arg(root.join(format!("core.video-draw.{name}.so")))
                .status()
                .unwrap()
                .success()
        );
    }

    /// The stage is a stand-in here. draw_stage_warp.c has the real one.
    #[test]
    fn reports_go_back_to_the_plugin_they_came_from() -> Result<()> {
        exercise_draw(false)
    }

    #[test]
    fn draw_claims_with_optional_dependencies_preserve_layer_ownership() -> Result<()> {
        exercise_draw(true)
    }

    fn exercise_draw(dependencies: bool) -> Result<()> {
        let add = |root: &Path, name: &str, claims: &[&str], supports: &str, build: &[&str]| {
            add(root, name, claims, supports, build, dependencies)
        };
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        add(root, "badge", &[], "", &["-DLAYER"]);
        add(
            root,
            "grain",
            &[EFFECT],
            "tint",
            &["-DEFFECT", "-DLAYER", "-DSUPPORT"],
        );
        add(root, "menu", &[], "", &["-DLAYER", "-DREDRAW=1"]);
        add(root, "place", &[PLACE], "", &["-DVIEWPORT=0.5f"]);
        add(root, "tint", &[EFFECT], "", &["-DEFFECT"]);
        add(root, "zoom", &[VIEW], "", &["-DVIEWPORT=0.25f"]);
        let mut d = Drawing::open(
            Factories::load(Slot::VideoDraw, Slot::VideoDraw.arranged(root, &[])?)?,
            Default::default(),
            Mode {
                width: 64,
                height: 64,
                fps: 50,
            },
            Profile::H264,
            NonNull::dangling(),
        )?;
        assert!(d.budget_us == 5000 && d.can_redraw());
        let name = |id: *const c_char| {
            unsafe { std::ffi::CStr::from_ptr(id) }
                .to_str()
                .unwrap()
                .rsplit('.')
                .next()
                .unwrap()
        };
        let names = |layers: &[LayerInput]| {
            let mut all: Vec<_> = layers.iter().map(|l| name(l.id)).collect();
            all.sort();
            all
        };
        // Run one picture and let the test play the stage.
        let picture =
            |d: &mut Drawing, stage: &mut dyn FnMut(&mut DrawInputs, &mut [LayerInput])| {
                d.around(|p| {
                    let (inputs, layers) = unsafe {
                        (
                            &mut *p,
                            std::slice::from_raw_parts_mut((*p).layer, (*p).layers as usize),
                        )
                    };
                    stage(inputs, layers);
                    0
                })
            };
        let half = |x: f32, y: f32| {
            Viewport::default()
                .crop([0., 0., x, 1.])
                .placed(Viewport::default().crop([0., 0., y, 1.]).turned())
        };

        picture(&mut d, &mut |p, layers| {
            // Each asked for its half only, and the front effect leads.
            assert_eq!((p.view, p.moves), (half(0.25, 0.5), 1));
            assert_eq!(name(p.effect.id), "grain");
            assert_eq!(names(layers), ["badge", "grain", "menu"]);
            p.ran = 1;
            p.shown = half(0.25, 0.4);
            for l in layers {
                (l.order, l.shown) = match name(l.id) {
                    "menu" => (0, 3),
                    "grain" => (1, 1),
                    _ => (2, 0),
                };
                l.area = [l.order as f32, 0., 1., 1.];
            }
        });
        assert_eq!(d.viewport, Some(half(0.25, 0.4)));
        // Topmost first, without the badge, which takes no input.
        let panel = |name: &str, order: f32, focus| Panel {
            name: name.into(),
            image: None,
            area: [order, 0., 1., 1.],
            pointer: true,
            focus,
        };
        assert_eq!(
            d.panels,
            [panel(".grain", 1., false), panel(".menu", 0., true)]
        );

        // A skipped picture says nothing about what is on the display. A click
        // waits until the stage runs again.
        d.raise = Some(".menu".into());
        assert!(d.redraw(0));
        let raised = |layers: &[LayerInput]| {
            layers
                .iter()
                .filter(|l| l.raise != 0)
                .map(|l| name(l.id))
                .collect::<Vec<_>>()
        };
        picture(&mut d, &mut |_, layers| {
            assert_eq!(raised(layers), ["menu"])
        });
        assert!(d.panels.len() == 2 && d.viewport.is_some());
        picture(&mut d, &mut |p, layers| {
            assert_eq!(raised(layers), ["menu"]);
            p.ran = 1;
        });
        picture(&mut d, &mut |p, layers| {
            assert!(raised(layers).is_empty());
            p.ran = 1;
        });
        assert!(d.panels.is_empty());

        #[cfg(linux_pyrowave)]
        let retired = {
            let count = std::rc::Rc::new(std::cell::Cell::new(0));
            let out = count.clone();
            d.before_close = Some(Box::new(move || out.set(out.get() + 1)));
            count
        };
        // Two fail in one picture, one of them twice. The effect behind takes
        // over and the rest stay.
        picture(&mut d, &mut |p, layers| {
            (p.ran, p.effect.result) = (1, -3);
            for l in layers {
                l.result = match name(l.id) {
                    "badge" => -1,
                    "grain" => 9,
                    _ => 1,
                };
            }
        });
        #[cfg(linux_pyrowave)]
        assert_eq!(retired.get(), 2);
        picture(&mut d, &mut |p, layers| {
            assert_eq!(name(p.effect.id), "tint");
            assert_eq!(names(layers), ["menu"]);
            assert_eq!(p.moves, 1);
            (p.ran, p.effect.result) = (1, -1);
        });
        picture(&mut d, &mut |p, _| assert!(p.effect.run.is_none()));

        // An impossible rectangle turns off that plugin, not the other half.
        // In its own folder, since a loaded library is not read again.
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        add(root, "place", &[PLACE], "", &["-DVIEWPORT=0.5f"]);
        add(root, "zoom", &[VIEW], "", &["-DVIEWPORT=1.5f"]);
        let mut d = Drawing::open(
            Factories::load(Slot::VideoDraw, Slot::VideoDraw.arranged(root, &[])?)?,
            Default::default(),
            Mode {
                width: 64,
                height: 64,
                fps: 50,
            },
            Profile::H264,
            NonNull::dangling(),
        )?;
        picture(&mut d, &mut |p, _| assert_eq!(p.view, half(1., 0.5)));
        assert_eq!(d.draws.running().count(), 1);
        Ok(())
    }
}
