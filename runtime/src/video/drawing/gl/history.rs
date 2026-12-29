//! Run on the SDL thread with SDL_VIDEODRIVER=offscreen. The same three
//! independent libraries are opened natively and by real SDK User workers.
use super::*;
use crate::plugins::packaged::Slot;
use std::{fs, process::Command, time::Duration};

const EDGE: u32 = 64;
const MODE: Mode = Mode {
    width: EDGE,
    height: EDGE,
    fps: 60,
};

fn load<R>(slot: Slot, root: &Path, sandbox: bool) -> Result<Factories<R>> {
    if sandbox {
        Factories::isolated_fixture(slot, root)
    } else {
        Factories::load(slot, slot.arranged(root, &[])?)
    }
}

fn check(canvas: &mut Canvas<Window>, root: &Path, sandbox: bool) -> Result<()> {
    let mut drawing = GlDrawing::open(
        canvas,
        load(Slot::VideoDraw, root, sandbox)?,
        load(Slot::VideoSource, root, sandbox)?,
        MODE,
        Profile::H264,
    )?
    .ok_or("no OpenGL draw stage")?;
    let colour = |id: u8| [24 + id * 13, 167 - id * 11, 212 - id * 19];
    // A generated warmup frame lets asynchronous sources become ready.
    // Frame 3 is generated between real frames 2 and 4. Frame 5 follows a
    // reset and must see its own input even if no new stream frame is due.
    for (id, visible) in [0, 1, 1, 2, 2, 5].into_iter().enumerate() {
        if id == 5 {
            drawing.reset();
            assert!(drawing.plugins.panels.is_empty());
        }
        let mut meta = FrameMeta::default();
        if matches!(id, 1 | 2 | 4) {
            meta.tags[0] = id as u32;
        }
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            let [r, g, b] = colour(id as u8);
            canvas.set_draw_color(Color::RGB(r, g, b));
            canvas.clear();
            assert!(drawing.draw(&meta, id as u64, 0));
            assert_eq!(drawing.plugins.draws.running().count(), 2);
            assert_eq!(drawing.plugins.sources.running().count(), 1);
            if !drawing.plugins.panels.is_empty() {
                break;
            }
            assert!(
                matches!(id, 0 | 5) && Instant::now() < until,
                "missing source"
            );
            canvas.present();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(drawing.plugins.panels.len(), 1);
        let panel = &drawing.plugins.panels[0];
        assert!(panel.pointer && panel.focus);
        assert_eq!(panel.name, ".panel");
        assert_eq!(panel.area, [0.5, 0., 0.5, 1.]);
        assert_eq!(panel.image.is_some(), sandbox);
        let image = canvas.read_pixels(None, PixelFormatEnum::RGB24)?;
        let (pixels, tail) = image.as_chunks::<3>();
        assert!(tail.is_empty());
        assert_eq!(pixels.len(), MODE.pixels());
        for (i, pixel) in pixels.iter().enumerate() {
            let (x, y) = (i as u32 % EDGE, i as u32 / EDGE);
            // The pointer panel covers the right half. The history layer
            // overlaps its left edge, behind on odd frames and above on even.
            let actual_picture = x < EDGE / 2 || (id % 2 == 0 && x < 3 * EDGE / 4);
            let expected = if actual_picture {
                colour(visible)
            } else if y < EDGE / 2 {
                [0, 192, 0]
            } else {
                [0, 0, 192]
            };
            assert_eq!(*pixel, expected, "worker={sandbox} id={id} x={x} y={y}");
        }
        canvas.present();
    }
    eprintln!(
        "sandbox={sandbox} GL sRGB picture IDs 0,1,1,2,2,5 with generated frame and reset. Pattern source, pointer/focus and cursor/back overlap exact for 6 x 64x64 pixels"
    );
    Ok(())
}

#[test]
#[ignore = "requires desktop GL, private worker contexts and a C compiler"]
fn isolated_gl_picture_history_and_layers() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    Factories::<VideoDraw>::draw_package(root, "pattern")?;
    for name in ["history", "panel"] {
        let id = format!("core.video-draw.{name}");
        let mut binding = serde_json::json!({"id":id, "contract":"video-draw/1", "name":name});
        if name == "history" {
            binding["claims"] = serde_json::json!(["picture.effect"]);
        }
        fs::write(
            root.join(format!("video-draw.{name}.json")),
            serde_json::to_vec(&binding)?,
        )?;
        assert!(
            Command::new("cc")
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .args([
                    "-std=c11",
                    "-Wall",
                    "-Wextra",
                    "-Werror",
                    "-fPIC",
                    "-shared",
                    "-I../client/include"
                ])
                .arg(format!("native/tests/draw_gl_{name}.c"))
                .args(["-lGL", "-o"])
                .arg(root.join(format!("{id}.so")))
                .status()?
                .success()
        );
    }
    let (_sdl, mut canvas) = effects::offscreen(EDGE, EDGE)?;
    check(&mut canvas, root, false)?;
    check(&mut canvas, root, true)
}

#[test]
#[ignore = "requires Linux SDL offscreen, desktop GL, GLES 3 and SDK User workers"]
fn isolated_draw_profile_limits() -> Result<()> {
    use sdl2::video::GLProfile;
    use std::ffi::CStr;
    unsafe extern "C" {
        fn glGetString(name: u32) -> *const c_char;
    }
    assert_eq!(std::env::var("SDL_VIDEODRIVER")?, "offscreen");
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    for name in ["zoom", "plan"] {
        Factories::<VideoDraw>::draw_package(root, name)?;
    }
    let expected = EffectPlan {
        size: 16,
        scale: 1,
        deband: 8,
        dither: 2,
    };
    // First prove the same worker images can request a real zoom and plan
    // on a supported Linux presenter. Keep the input black outside the crop.
    {
        let (_sdl, mut canvas) = effects::offscreen(EDGE, EDGE)?;
        let mut drawing = GlDrawing::open(
            &canvas,
            load(Slot::VideoDraw, root, true)?,
            Factories::default(),
            MODE,
            Profile::H264,
        )?
        .ok_or("missing Linux GL presenter")?;
        let draws = &drawing.plugins.draws;
        assert_eq!(draws.running().count(), 2);
        assert!(draws.running().all(|i| draws[i].overlay_image().is_some()));
        assert_eq!(draws.effect_plan().unwrap().1, expected);
        canvas.set_draw_color(Color::RGB(0, 0, 0));
        canvas.clear();
        canvas.set_draw_color(Color::RGB(0, 255, 0));
        canvas.fill_rect(sdl2::rect::Rect::new(14, 14, 36, 36))?;
        let input = canvas.read_pixels(None, PixelFormatEnum::RGB24)?;
        assert_eq!(
            input
                .as_chunks::<3>()
                .0
                .iter()
                .filter(|p| **p == [0, 255, 0])
                .count(),
            36 * 36
        );
        assert!(drawing.draw(&FrameMeta::default(), 1, 0));
        let output = canvas.read_pixels(None, PixelFormatEnum::RGB24)?;
        assert_eq!(output.len(), 64 * 64 * 3);
        assert!(output.as_chunks::<3>().0.iter().all(|p| *p == [0, 255, 0]));
        eprintln!("SDK User Linux OpenGL accepted zoom and plan, green pixels 1296 -> 4096");
    }
    // A custom owner can ask for a different profile. The callback adapter
    // must decline those contexts. The separate plan needs no GL objects.
    for (name, backend, profile, version) in [
        ("GL21", 5, GLProfile::Compatibility, (2, 1)),
        ("GLES", 4, GLProfile::GLES, (3, 0)),
    ] {
        let sdl = sdl2::init()?;
        let video = sdl.video()?;
        video.gl_attr().set_context_profile(profile);
        video.gl_attr().set_context_version(version.0, version.1);
        let window = video
            .window("Profile test", EDGE, EDGE)
            .hidden()
            .opengl()
            .build()?;
        let context = window.gl_create_context()?;
        window.gl_make_current(&context)?;
        // SAFETY: this offscreen context remains current until all providers
        // are closed. GL_VERSION is a borrowed, NUL-terminated string.
        let (device, label) = unsafe {
            let device =
                NonNull::new(sdl2::sys::SDL_GL_GetCurrentContext()).ok_or("no GL device")?;
            let label = glGetString(0x1f02);
            assert!(!label.is_null());
            (device, CStr::from_ptr(label).to_str()?.to_owned())
        };
        assert_eq!(label.starts_with("OpenGL ES"), backend == 4);
        for sandbox in [false, true] {
            let draws = load::<VideoDraw>(Slot::VideoDraw, root, sandbox)?.draw(
                MODE,
                Profile::H264,
                device,
                backend,
            )?;
            assert_eq!(draws.running().count(), if sandbox { 1 } else { 2 });
            assert!(
                draws
                    .running()
                    .all(|i| draws[i].overlay_image().is_some() == sandbox)
            );
            let view = draws.viewport().expect("valid view");
            assert_eq!(
                view.source,
                if sandbox {
                    [0., 0., 1., 1.]
                } else {
                    [0.25, 0.25, 0.5, 0.5]
                }
            );
            assert_eq!(draws.effect_plan().unwrap().1, expected);
        }
        eprintln!(
            "{name} native zoom accepted, SDK User raw profile refused, device-free plan 1,8,2 retained in both modes, context={label}"
        );
    }
    Ok(())
}
