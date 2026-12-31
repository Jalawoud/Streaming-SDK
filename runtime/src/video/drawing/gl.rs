//! OpenGL draw stage. The SDL renderer owns the current context and the swap.
use super::*;

#[cfg(all(test, target_os = "linux"))]
mod effects;
#[cfg(all(test, target_os = "linux"))]
mod history;
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) mod isolated;

#[cfg(target_os = "linux")]
type PresentLayer =
    unsafe extern "C" fn(*const LayerInput, *const c_void, *mut c_void, *mut c_void) -> i32;

unsafe extern "C" {
    fn streaming_gl_prepare_effect(stage: *mut c_void) -> i32;
    fn streaming_gl_effect(
        stage: *mut c_void,
        plan: *const EffectPlan,
        bytes: *const u8,
        len: usize,
        width: u32,
        height: u32,
        full_range: i32,
    ) -> i32;
    fn streaming_gl_open(renderer: *mut sdl2::sys::SDL_Renderer) -> *mut c_void;
    fn streaming_gl_device(stage: *mut c_void) -> *mut c_void;
    #[cfg(target_os = "linux")]
    fn streaming_gl_set_surfaces(
        stage: *mut c_void,
        callback: unsafe extern "C" fn(*const EffectInput, u32, u32, *mut u32) -> i32,
        layer: PresentLayer,
        begin: unsafe extern "C" fn(
            *const EffectInput,
            *const LayerInput,
            *const c_void,
            *const c_void,
        ),
    );
    #[cfg(target_os = "linux")]
    fn streaming_external_begin_layer(
        effect: *const EffectInput,
        input: *const LayerInput,
        frame: *const c_void,
        state: *const c_void,
    );
    #[cfg(target_os = "linux")]
    fn streaming_external_present_layer(
        input: *const LayerInput,
        frame: *const c_void,
        state: *mut c_void,
        sample: *mut c_void,
    ) -> i32;
    #[cfg(target_os = "linux")]
    fn streaming_external_prepare_gl(
        context: *mut c_void,
        effect: Option<EffectFn>,
        layer: Option<LayerFn>,
        width: u32,
        height: u32,
    );
    #[cfg(target_os = "linux")]
    fn streaming_external_gl_surfaces(
        effect: *const EffectInput,
        width: u32,
        height: u32,
        names: *mut u32,
    ) -> i32;
    fn streaming_gl_draw(
        stage: *mut c_void,
        inputs: *mut DrawInputs,
        frame: *const FrameMeta,
        id: u64,
        now_us: u64,
        target_us: u64,
    ) -> i32;
    fn streaming_gl_reset(stage: *mut c_void);
    fn streaming_gl_close(stage: *mut c_void);
}

struct Stage(NonNull<c_void>);

impl Drop for Stage {
    fn drop(&mut self) {
        // SAFETY: the plugins have closed, the SDL context is still current.
        unsafe { streaming_gl_close(self.0.as_ptr()) };
    }
}

pub(in crate::video) struct GlDrawing {
    // Drop all plugin contexts before releasing the stage.
    pub plugins: Drawing,
    stage: Stage,
}

impl GlDrawing {
    pub fn open(
        canvas: &Canvas<Window>,
        draws: Factories<VideoDraw>,
        sources: Factories<VideoSource>,
        mode: Mode,
        profile: Profile,
    ) -> Result<Option<Self>> {
        #[cfg(target_os = "android")]
        let (renderer, backend) = ("opengles2", crate::plugins::native::draw::GLES);
        #[cfg(target_os = "macos")]
        let (renderer, backend) = ("opengl", crate::plugins::native::draw::GL21);
        #[cfg(target_os = "linux")]
        let (renderer, backend) = ("opengl", crate::plugins::native::draw::OPENGL);
        if draws.is_empty() || canvas.info().name != renderer {
            return Ok(None);
        }
        // SAFETY: called on the SDL thread after the first swap. Output
        // releases this stage on the same thread before dropping the canvas.
        let stage = Stage(
            NonNull::new(unsafe { streaming_gl_open(canvas.raw()) })
                .ok_or("Unable to initialize the OpenGL drawing stage")?,
        );
        // SAFETY: the trusted adapter is linked into the runtime. Its texture
        // names belong to this context and are borrowed only during draw.
        #[cfg(target_os = "linux")]
        unsafe {
            streaming_gl_set_surfaces(
                stage.0.as_ptr(),
                streaming_external_gl_surfaces,
                streaming_external_present_layer,
                streaming_external_begin_layer,
            );
        }
        let device = NonNull::new(unsafe { streaming_gl_device(stage.0.as_ptr()) })
            .ok_or("No current OpenGL context")?;
        let mut plugins = Drawing::open_backend(draws, sources, mode, profile, device, backend)?;
        if plugins.draws.effect_plan().is_some() {
            // SAFETY: SDL owns this live GL stage on this thread.
            let supported = unsafe { streaming_gl_prepare_effect(stage.0.as_ptr()) == 1 };
            if !supported {
                plugins.drop_plans("presenter does not support effect plans");
            }
        }
        if plugins.is_empty() {
            return Ok(None);
        }
        Ok(Some(Self { plugins, stage }))
    }

    /// Import dedicated textures before the transport starts filling its
    /// bounded queue. Do not simulate frames or advance any plugin state.
    #[cfg(target_os = "linux")]
    pub(in crate::video) fn prepare_stream(&mut self, canvas: &Canvas<Window>) {
        let Ok((w, h)) = canvas.output_size() else {
            return;
        };
        let draws = &self.plugins.draws;
        // SAFETY: the owning SDL context is current. Each active callback
        // identifies the proxy for its own live context. Nothing is retained
        // by the caller and only the proxy can authorize an import.
        unsafe {
            if self.plugins.sources.running().next().is_none()
                && let Some((i, run, _)) = draws.effect()
            {
                streaming_external_prepare_gl(draws[i].context(), Some(run), None, w, h);
            }
            for (i, run) in draws.layers() {
                streaming_external_prepare_gl(draws[i].context(), None, Some(run), w, h);
            }
        }
    }

    /// Render directly from the negotiated IYUV frame, replacing the SDL
    /// upload. Frame storage, the GL program and output all stay local.
    pub fn effect(&mut self, frame: &Frame) -> bool {
        let Some((_, plan)) = self.plugins.draws.effect_plan() else {
            return false;
        };
        // SAFETY: a valid GL stage with a current SDL context. The adapter
        // checks the complete byte layout before reading any input plane.
        let ok = !frame.2.ten()
            && !frame.2.full()
            && unsafe {
                streaming_gl_effect(
                    self.stage.0.as_ptr(),
                    &plan,
                    frame.0.as_ptr(),
                    frame.0.len(),
                    frame.3.width,
                    frame.3.height,
                    i32::from(frame.1.tags[2] & 2 != 0),
                ) == 1
            };
        if !ok {
            self.plugins.drop_plans("effect plan failed on OpenGL");
        } else if let Some(counts) = &mut self.plugins.counts {
            counts.applied(plan);
        }
        ok
    }

    pub fn reset(&mut self) {
        self.plugins.reset();
        unsafe { streaming_gl_reset(self.stage.0.as_ptr()) };
    }

    pub fn draw(&mut self, frame: &FrameMeta, id: u64, target: u64) -> bool {
        // SAFETY: the stage borrows metadata, arrays and callbacks for this call only.
        self.plugins.around(|inputs| unsafe {
            streaming_gl_draw(
                self.stage.0.as_ptr(),
                inputs,
                frame,
                id,
                ml_frame_clock(),
                target,
            )
        }) == 1
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::plugins::packaged::Slot;
    use std::{fs, process::Command};

    // Run in isolation with SDL_VIDEODRIVER=offscreen LIBGL_ALWAYS_SOFTWARE=1.
    #[test]
    #[ignore = "requires desktop OpenGL 3.3 and an isolated SDL video thread"]
    fn sdl_draw_source_pixels_and_input() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        for (slot, name, source) in [
            ("video-draw", "panel", "native/tests/draw_gl_panel.c"),
            ("video-draw", "zoom", "../client/examples/draw/zoom.c"),
            ("video-draw", "warm", "../client/examples/draw/warm.c"),
            (
                "video-source",
                "pattern",
                "../client/examples/draw/pattern.c",
            ),
        ] {
            let binding = format!("{slot}.{name}.json");
            if name == "panel" {
                fs::write(
                    root.join(binding),
                    r#"{"id":"core.video-draw.panel","contract":"video-draw/1","name":"Panel"}"#,
                )?;
            } else {
                fs::copy(
                    Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("../client/examples/draw")
                        .join(&binding),
                    root.join(binding),
                )?;
            }
            assert!(
                Command::new("cc")
                    .current_dir(env!("CARGO_MANIFEST_DIR"))
                    .args([
                        "-std=c11",
                        "-Wall",
                        "-Wextra",
                        "-Werror",
                        "-shared",
                        "-fPIC",
                        "-I../client/include",
                        source,
                        "-lGL",
                        "-o"
                    ])
                    .arg(root.join(format!("core.{slot}.{name}.so")))
                    .status()?
                    .success()
            );
        }
        let sdl = sdl2::init()?;
        let video = sdl.video()?;
        let window = video
            .window("draw test", 64, 64)
            .hidden()
            .opengl()
            .build()?;
        let index = sdl2::render::drivers()
            .position(|d| d.name == "opengl")
            .unwrap();
        let mut canvas = window
            .into_canvas()
            .index(index as u32)
            .accelerated()
            .build()?;
        canvas.present();
        let mut drawing = GlDrawing::open(
            &canvas,
            Factories::load(Slot::VideoDraw, Slot::VideoDraw.arranged(root, &[])?)?,
            Factories::load(Slot::VideoSource, Slot::VideoSource.arranged(root, &[])?)?,
            Mode {
                width: 64,
                height: 64,
                fps: 60,
            },
            Profile::H264,
        )?
        .expect("plugin declined OpenGL");
        for id in [1, 2] {
            canvas.set_draw_color(Color::RGB(255, 0, 192));
            canvas.clear();
            assert!(drawing.draw(&FrameMeta::default(), id, 0));
            let pixels = canvas.read_pixels(None, PixelFormatEnum::RGB24)?;
            let rgb = |x: usize, y: usize| {
                let at = (y * 64 + x) * 3;
                &pixels[at..at + 3]
            };
            assert_eq!(rgb(12, 12), [255, 0, 96]);
            assert_eq!(rgb(48, 12), [0, 192, 0]);
            assert_eq!(rgb(48, 48), [0, 0, 192]);
            assert_eq!(
                drawing.plugins.viewport.unwrap(),
                Viewport::default().crop([0.25, 0.25, 0.5, 0.5])
            );
            assert_eq!(
                drawing.plugins.panels,
                [Panel {
                    name: ".panel".into(),
                    image: None,
                    area: [0.5, 0., 0.5, 1.],
                    pointer: true,
                    focus: true,
                }]
            );
            canvas.present();
            drawing.reset();
            assert!(drawing.plugins.panels.is_empty() && drawing.plugins.viewport.is_none());
        }
        Ok(())
    }
}
