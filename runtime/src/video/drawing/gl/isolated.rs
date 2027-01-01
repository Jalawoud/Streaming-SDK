//! Linux, run alone with SDL_VIDEODRIVER=offscreen LIBGL_ALWAYS_SOFTWARE=1
//! STREAMING_TEST_PLUGINS=/absolute/path/to/client-plugins/build/out and
//! cargo test --lib isolated_draw_plugins -- --ignored --nocapture --test-threads=1.
//! All provider code runs in SDK workers. Only SDL and the compositor run here.
use super::*;
use crate::{
    desktop::provider::{FocusedEvent, InputReport},
    plugins::{
        native::{Desktop, Stream, VideoFilter, hooks},
        packaged::Slot,
    },
};
use sdl2::keyboard::Scancode;
use std::path::PathBuf;

const W: u32 = 960;
const H: u32 = 540;
const MODE: Mode = Mode {
    width: W / 2,
    height: H / 2,
    fps: 60,
};

fn screen(
    canvas: &mut Canvas<Window>,
    drawing: &mut GlDrawing,
    frame: &FrameMeta,
) -> Result<Vec<u8>> {
    canvas.set_draw_color(Color::RGB(0, 128, 0));
    canvas.clear();
    assert!(drawing.draw(frame, frame.tags[0].into(), 0));
    assert_eq!(drawing.plugins.draws.running().count(), 1);
    let pixels = canvas.read_pixels(None, PixelFormatEnum::RGB24)?;
    canvas.present();
    Ok(pixels)
}

fn record(name: &str, pixels: &[u8]) -> Result<()> {
    if let Some(path) = std::env::var_os("STREAMING_DRAW_RECORD") {
        use std::io::Write;
        let mut file = std::fs::File::create(PathBuf::from(path).join(format!("{name}.ppm")))?;
        write!(file, "P6\n{W} {H}\n255\n")?;
        file.write_all(pixels)?;
    }
    Ok(())
}

fn open(canvas: &Canvas<Window>, root: &Path) -> Result<GlDrawing> {
    GlDrawing::open(
        canvas,
        Factories::<VideoDraw>::isolated_fixture(Slot::VideoDraw, root)?,
        Factories::default(),
        MODE,
        Profile::H264,
    )?
    .ok_or_else(|| "worker declined the OpenGL presenter".into())
}

fn scaler(canvas: &mut Canvas<Window>, root: &Path) -> Result<()> {
    let mut filters = Factories::<VideoFilter>::isolated_fixture(Slot::VideoFilter, root)?;
    let mut draws = Factories::<VideoDraw>::isolated_fixture(Slot::VideoDraw, root)?;
    filters.prepare_frame_copy(&mut draws, MODE, Profile::H264)?;
    let mut filter = filters.filter(MODE, Profile::H264)?;
    assert_eq!(filter.running().count(), 1);
    let mut drawing = GlDrawing::open(canvas, draws, Factories::default(), MODE, Profile::H264)?
        .ok_or("worker declined the OpenGL presenter")?;
    let mut yuv = vec![128; Profile::H264.size(MODE)];
    let mut samples = Vec::new();
    for n in 1..=12 {
        let meta = FrameMeta {
            tags: [n, n * 1500, 1, 0],
            ..Default::default()
        };
        for row in yuv[..MODE.pixels()]
            .as_chunks_mut::<{ MODE.width as usize }>()
            .0
        {
            let (left, right) = row.split_at_mut(MODE.width as usize / 2);
            left.fill(if n % 2 == 1 { 60 } else { 191 });
            right.fill(if n % 2 == 1 { 191 } else { 60 });
        }
        // The input arrives via video-filter/1. The effect must find the
        // matching frame in the same worker, upscale it and replace green.
        let start = Instant::now();
        filter[0].filter(&mut yuv, &meta)?;
        let pixels = screen(canvas, &mut drawing, &meta)?;
        if n > 2 {
            samples.push(start.elapsed().as_micros());
        }
        let sample = |x| {
            let i = ((H / 2 * W + x) * 3) as usize;
            &pixels[i..i + 3]
        };
        let (left, right) = (sample(W / 4), sample(W * 3 / 4));
        eprintln!(
            "scaler frame {n}, {}x{} -> {W}x{H}, left {left:?}, right {right:?}",
            MODE.width, MODE.height
        );
        let (dark, bright) = if n % 2 == 1 {
            (left, right)
        } else {
            (right, left)
        };
        assert!(dark.iter().all(|v| (44..=58).contains(v)));
        assert!(bright.iter().all(|v| (197..=211).contains(v)));
        if n == 1 {
            record("scaler", &pixels)?;
        }
    }
    samples.sort_unstable();
    eprintln!(
        "isolated filter, effect, offscreen readback and present (10 warmed samples, us): {samples:?}"
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires external paired scaler fixture in STREAMING_TEST_PLUGINS"]
fn isolated_paired_scaler() -> Result<()> {
    let root = PathBuf::from(std::env::var("STREAMING_TEST_PLUGINS")?);
    let (_sdl, mut canvas) = effects::offscreen(W, H)?;
    scaler(&mut canvas, &root.join("scaler/core-plugins"))
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires a paired provider that explicitly declines isolated draw"]
fn isolated_declined_pair_skips_frame_copy() -> Result<()> {
    let root = PathBuf::from(std::env::var("STREAMING_TEST_DECLINED_PAIR_DIR")?);
    // Same IDs, same bytes, distinct installation paths. Neither provider
    // can establish that the other depends on its worker.
    let other = tempfile::tempdir()?;
    for file in std::fs::read_dir(&root)? {
        let file = file?;
        if file.file_type()?.is_file() {
            std::fs::copy(file.path(), other.path().join(file.file_name()))?;
        }
    }
    let mut filters = Factories::<VideoFilter>::isolated_fixture(Slot::VideoFilter, &root)?;
    let mut draws = Factories::<VideoDraw>::isolated_fixture(Slot::VideoDraw, other.path())?;
    filters.prepare_frame_copy(&mut draws, MODE, Profile::H264)?;
    assert!(!filters.is_empty() && !draws.is_empty());
    drop((filters, draws));

    for selected in [false, true] {
        let mut filters = Factories::<VideoFilter>::isolated_fixture(Slot::VideoFilter, &root)?;
        let mut draws = if selected {
            Factories::<VideoDraw>::isolated_fixture(Slot::VideoDraw, &root)?
        } else {
            Factories::default()
        };
        filters.prepare_frame_copy(&mut draws, MODE, Profile::H264)?;
        assert!(filters.is_empty() && draws.is_empty());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires isolated Linux media workers and GL 3.3"]
fn isolated_shader_upscale() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../client/examples/draw/upscale");
    let mut cc = crate::fixture_compiler()?;
    cc.arg("-DREQUIRE_ISOLATION");
    if std::env::var("STREAMING_DRAW_GPU")
        .is_ok_and(|s| s.starts_with("core.video-draw.scale-luma="))
    {
        cc.arg("-DREQUIRE_HARDWARE");
    }
    for role in ["video-draw", "video-filter"] {
        let file = format!("{role}.scale-luma.json");
        std::fs::copy(source.join(&file), dir.path().join(file))?;
    }
    assert!(
        cc.current_dir(source)
            .args([
                "-std=c11",
                "-fPIC",
                "-shared",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-I../../../include",
                "scale-luma.c",
                "-lGL",
                "-o"
            ])
            .arg(dir.path().join("core.video-draw.scale-luma.so"))
            .status()?
            .success()
    );
    let (_sdl, mut canvas) = effects::offscreen(W, H)?;
    scaler(&mut canvas, dir.path())
}

fn overlay(
    canvas: &mut Canvas<Window>,
    root: &Path,
    menu: bool,
    style: Option<&str>,
) -> Result<Vec<u8>> {
    #[cfg(target_os = "linux")]
    Factories::<VideoDraw>::take_shared_draws();
    let mut drawing = if let Some(style) = style {
        let mut selected = Slot::VideoDraw.arranged(root, &[])?;
        assert_eq!(selected.plugins.len(), 1);
        selected.plugins[0]
            .config
            .insert("style".into(), style.into());
        GlDrawing::open(
            canvas,
            Factories::<VideoDraw>::isolated_selection(Slot::VideoDraw, selected)?,
            Factories::default(),
            MODE,
            Profile::H264,
        )?
        .ok_or("overlay declined")?
    } else {
        open(canvas, root)?
    };
    let mut shown = Vec::new();
    let mut keys = Factories::<Desktop>::isolated_fixture(Slot::Desktop, root)?.desktop()?;
    assert_eq!(keys.running().count(), 1);
    assert!(keys[0].watches() && keys[0].extended());
    let mut hooks = if menu {
        None
    } else {
        Some(Plugins::<Stream>::isolated_hooks(root, MODE)?)
    };
    let mut meta = FrameMeta {
        tags: [1, 1500, 1, 0],
        ..Default::default()
    };
    let background = screen(canvas, &mut drawing, &meta)?;
    assert!(
        background
            .as_chunks::<3>()
            .0
            .iter()
            .all(|p| *p == [0, 128, 0])
    );
    let (name, key) = if menu {
        ("controllers", Scancode::O)
    } else {
        ("graphs", Scancode::S)
    };
    for visible in [true, false] {
        for down in [true, false] {
            let event = FocusedEvent::shortcut(key, down, W, H);
            assert_eq!(keys[0].map(&event, &mut [InputReport::default(); 16]), -2);
        }
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            meta.tags[0] += 1;
            meta.tags[1] += 1500;
            if let Some(hooks) = &mut hooks {
                assert_eq!(hooks.running().count(), 1);
                let at = u64::from(meta.tags[0]) * 16_667;
                let a = hooks::Arrival {
                    frame: meta.tags[0],
                    rtp: meta.tags[1],
                    bytes: 32,
                    idr: 0,
                    rtt_ms: 12,
                    variance_ms: 1,
                    first_us: at,
                    assembled_us: at + 100,
                };
                hooks[0].dispatch(hooks::Event::Arrival(a, vec![0; 32]));
                hooks[0].counters(|| hooks::Counters {
                    wire_bytes: u64::from(meta.tags[0]) * 1000,
                    ..Default::default()
                });
            }
            let pixels = screen(canvas, &mut drawing, &meta)?;
            let changed = pixels
                .as_chunks::<3>()
                .0
                .iter()
                .filter(|p| **p != [0, 128, 0])
                .count();
            if (visible && changed > 10_000) || (!visible && changed == 0) {
                let panels = &drawing.plugins.panels;
                assert_eq!(panels.len(), usize::from(menu && visible));
                if visible {
                    if menu {
                        assert!(panels[0].pointer && panels[0].focus);
                    } else {
                        // Default graph position is on the right.
                        assert!(
                            pixels
                                .as_chunks::<{ W as usize * 3 }>()
                                .0
                                .iter()
                                .all(|line| {
                                    line[..W as usize / 4 * 3]
                                        .as_chunks::<3>()
                                        .0
                                        .iter()
                                        .all(|p| *p == [0, 128, 0])
                                })
                        );
                    }
                    assert!(
                        pixels
                            .as_chunks::<3>()
                            .0
                            .iter()
                            .filter(|p| p[0] > 120 && p[2] > 120)
                            .count()
                            > 100,
                        "{name} returned a blank surface"
                    );
                    if let Some(style) = style {
                        record(&format!("{name}-{style}"), &pixels)?;
                    } else {
                        record(name, &pixels)?;
                    }
                    shown = pixels;
                }
                eprintln!(
                    "{name} visible={visible}, {changed} pixels differ from plain picture, {} focused panels",
                    panels.len()
                );
                break;
            }
            assert!(
                Instant::now() < deadline,
                "{name} failed to switch to visible={visible}, {changed} pixels changed"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }
    #[cfg(target_os = "linux")]
    if std::env::var_os("STREAMING_REQUIRE_SHARED").is_some() {
        assert_eq!(
            Factories::<VideoDraw>::take_shared_draws(),
            (0, 1),
            "expected one shared texture for {name}"
        );
    }
    Ok(shown)
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires Linux SDK sandbox, desktop GL 3.3 and the external client-plugins fixture"]
fn isolated_draw_plugins() -> Result<()> {
    draw_fixtures(true, false)
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires the isolated controller and graphs fixtures, independent of picture effects"]
fn isolated_draw_overlays() -> Result<()> {
    draw_fixtures(false, false)
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires the current controller and graphs fixtures with Automatic, Desktop and TV styles"]
fn isolated_automatic_overlay_style() -> Result<()> {
    draw_fixtures(false, true)
}

#[cfg(target_os = "macos")]
fn apple_frame() -> Frame {
    let mut yuv = vec![128; Profile::H264.size(MODE)];
    for row in yuv[..MODE.pixels()]
        .as_chunks_mut::<{ MODE.width as usize }>()
        .0
        .iter_mut()
    {
        // Low-contrast bands, then a high-contrast edge and a flat field.
        for (x, y) in row.iter_mut().enumerate() {
            *y = if x < 256 {
                28 + (x / 16) as u8 * 4
            } else if x < 320 {
                60
            } else {
                191
            };
        }
    }
    Frame::new(
        yuv,
        FrameMeta {
            tags: [1, 1500, 3, 0],
            ..Default::default()
        },
        Profile::H264,
        MODE,
        0,
        None,
    )
}

#[cfg(target_os = "macos")]
fn apple_picture(canvas: &mut Canvas<Window>, root: &Path) -> Result<()> {
    let frame = apple_frame();
    let mut previous = Vec::new();
    for (sharp, deband, dither) in [(false, 0, 0), (true, 0, 0), (true, 8, 0), (true, 8, 2)] {
        let mut selection = Slot::VideoDraw.arranged(root, &[])?;
        assert_eq!(selection.plugins.len(), 1);
        let binding = &mut selection.plugins[0];
        assert_eq!(
            binding.provider.id(),
            "core.video-draw.xanderfrangos.picture"
        );
        binding.config.insert("sharp".into(), sharp.into());
        binding.config.insert(
            "debanding".into(),
            if deband == 0 { "Off" } else { "Strong" }.into(),
        );
        binding.config.insert(
            "dithering".into(),
            if dither == 0 { "Off" } else { "Normal" }.into(),
        );
        let draws = Factories::<VideoDraw>::isolated_selection(Slot::VideoDraw, selection)?;
        let mut gl = GlDrawing::open(canvas, draws, Factories::default(), MODE, Profile::H264)?
            .ok_or("no Mac effect presenter")?;
        let (_, plan) = gl.plugins.draws.effect_plan().ok_or("missing plan")?;
        assert_eq!(
            (plan.scale, plan.deband, plan.dither),
            (u32::from(sharp), deband, dither)
        );
        assert!(gl.effect(&frame) && gl.draw(&frame.1, 1, 0));
        let pixels = canvas.read_pixels(None, PixelFormatEnum::RGB24)?;
        assert_eq!(pixels.len(), (W * H * 3) as usize);
        if !previous.is_empty() {
            let changed = pixels.iter().zip(&previous).filter(|(x, y)| x != y).count();
            eprintln!("Picture Effects {plan:?}: {changed} changed RGB channels");
            assert!(changed > 0);
        }
        previous = pixels;
        canvas.present();
    }
    record("picture", &previous)
}

pub(crate) fn draw_fixtures(include_scaler: bool, compare_styles: bool) -> Result<()> {
    let root = PathBuf::from(
        std::env::var_os("STREAMING_TEST_PLUGINS").ok_or("set STREAMING_TEST_PLUGINS")?,
    );
    let sdl = sdl2::init()?;
    let video = sdl.video()?;
    let window = video
        .window("isolated SDK draws", W, H)
        .hidden()
        .opengl()
        .build()?;
    let index = sdl2::render::drivers()
        .position(|d| d.name == "opengl")
        .ok_or("no GL driver")?;
    let mut canvas = window
        .into_canvas()
        .index(index as u32)
        .accelerated()
        .build()?;
    canvas.present();
    #[cfg(target_os = "macos")]
    apple_picture(&mut canvas, &root.join("picture-effects/core-plugins"))?;
    if include_scaler {
        scaler(&mut canvas, &root.join("scaler/core-plugins"))?;
        #[cfg(target_os = "macos")]
        scaler_settings(&mut canvas)?;
    }
    for (folder, menu) in [("controllers", true), ("graphs", false)] {
        let path = root.join(folder).join("core-plugins");
        let automatic = overlay(&mut canvas, &path, menu, None)?;
        if compare_styles {
            let changed = |pixels: Vec<u8>| {
                assert_eq!(pixels.len(), automatic.len());
                pixels
                    .chunks_exact(3)
                    .zip(automatic.chunks_exact(3))
                    .filter(|(a, b)| a != b)
                    .count()
            };
            let desktop = changed(overlay(&mut canvas, &path, menu, Some("Desktop"))?);
            let tv = changed(overlay(&mut canvas, &path, menu, Some("TV"))?);
            eprintln!("{folder} Automatic differs from Desktop by {desktop} pixels and TV by {tv}");
            let gamepad = std::env::var("STREAMING_LAUNCHER_UI").as_deref()
                == Ok("core.launcher-ui.xanderfrangos.gamepad");
            let (same, other) = if gamepad {
                (tv, desktop)
            } else {
                (desktop, tv)
            };
            assert!(other > 1000 && same * 4 < other);
        }
    }
    Ok(())
}

// A separate test because this one deliberately runs the same two example
// binaries in native mode too. Never load the external package fixtures here.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires Linux SDK workers, cc and a dedicated desktop GL 3.3 context"]
fn isolated_draw_continuation() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    for name in ["warm", "vignette"] {
        Factories::<VideoDraw>::draw_package(root, name)?;
    }
    let sdl = sdl2::init()?;
    let video = sdl.video()?;
    let window = video.window("stack", W, H).hidden().opengl().build()?;
    let index = sdl2::render::drivers()
        .position(|d| d.name == "opengl")
        .ok_or("no GL driver")?;
    let mut canvas = window
        .into_canvas()
        .index(index as u32)
        .accelerated()
        .build()?;
    canvas.present();
    for absent in [None, Some("warm"), Some("vignette")] {
        let saved = root.join("disabled");
        if let Some(name) = absent {
            std::fs::rename(root.join(format!("video-draw.{name}.json")), &saved)?;
        }
        let mut expected: Option<Vec<u8>> = None;
        for sandbox in [false, true] {
            let draws = if sandbox {
                Factories::<VideoDraw>::isolated_fixture(Slot::VideoDraw, root)?
            } else {
                Factories::<VideoDraw>::load(Slot::VideoDraw, Slot::VideoDraw.arranged(root, &[])?)?
            };
            let mut drawing =
                GlDrawing::open(&canvas, draws, Factories::default(), MODE, Profile::H264)?
                    .ok_or("refused desktop GL")?;
            canvas.set_draw_color(Color::RGB(180, 100, 200));
            canvas.clear();
            assert!(drawing.draw(&FrameMeta::default(), 1, 0));
            assert_eq!(
                drawing.plugins.draws.running().count(),
                if absent.is_some() { 1 } else { 2 }
            );
            let pixels = canvas.read_pixels(None, PixelFormatEnum::RGB24)?;
            canvas.present();
            let center = (((H / 2) * W + W / 2) * 3) as usize;
            eprintln!(
                "absent={absent:?} sandbox={sandbox} center={:?} corner={:?}",
                &pixels[center..center + 3],
                &pixels[..3]
            );
            assert_eq!(
                pixels[center + 2],
                if absent == Some("warm") { 200 } else { 100 }
            );
            assert_eq!(pixels[center], 180);
            assert_eq!(pixels[0] < 50, absent != Some("vignette"));
            if let Some(native) = expected.take() {
                assert_eq!(pixels.len(), native.len());
                assert!(pixels.iter().zip(native).all(|(a, b)| a.abs_diff(b) <= 1));
            } else {
                expected = Some(pixels);
            }
        }
        if let Some(name) = absent {
            std::fs::rename(&saved, root.join(format!("video-draw.{name}.json")))?;
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[path = "viewer_menu.rs"]
mod viewer_menu;

// The same binaries provide a source, independent crop and placement
// callbacks, a cached layer and a second layer sharing its input half.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires Linux SDK workers, cc and a dedicated desktop GL 3.3 context"]
fn isolated_draw_layers() -> Result<()> {
    use crate::desktop::provider::{DesktopEvent, Report};
    fn select<T>(root: &Path, slot: Slot, sandbox: bool) -> Result<Factories<T>> {
        if sandbox {
            Factories::<T>::isolated_fixture(slot, root)
        } else {
            Factories::load(slot, slot.arranged(root, &[])?)
        }
    }
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    for name in ["zoom", "menu", "split", "pattern"] {
        Factories::<VideoDraw>::draw_package(root, name)?;
    }
    let video = sdl2::init()?.video()?;
    let window = video.window("layers", W, H).hidden().opengl().build()?;
    let index = sdl2::render::drivers()
        .position(|d| d.name == "opengl")
        .ok_or("no GL driver")?;
    let mut canvas = window
        .into_canvas()
        .index(index as u32)
        .accelerated()
        .build()?;
    canvas.present();
    for source in [true, false] {
        let mut expected = Vec::new();
        for sandbox in [false, true] {
            let draws = select::<VideoDraw>(root, Slot::VideoDraw, sandbox)?;
            let sources = if source {
                select::<VideoSource>(root, Slot::VideoSource, sandbox)?
            } else {
                Factories::default()
            };
            let mut drawing = GlDrawing::open(&canvas, draws, sources, MODE, Profile::H264)?
                .ok_or("refused desktop GL")?;
            let mut keys = select::<Desktop>(root, Slot::Desktop, sandbox)?.desktop()?;
            assert_eq!(keys.running().count(), 1);
            assert_eq!(drawing.plugins.draws.running().count(), 3);
            assert_eq!(
                drawing.plugins.sources.running().count(),
                usize::from(source)
            );
            assert!(drawing.plugins.can_redraw());
            let mut id = 0;
            for (step, visible) in [false, true, false].into_iter().enumerate() {
                assert!(!drawing.plugins.redraw(1));
                if step > 0 {
                    for down in [true, false] {
                        let key = DesktopEvent::key(Scancode::F8, down, W, H);
                        assert_eq!(keys[0].desktop(&key, &mut [Report::default(); 4]), 0);
                    }
                    assert!(drawing.plugins.redraw(2));
                }
                let deadline = Instant::now() + Duration::from_secs(3);
                let pixels = loop {
                    id += 1;
                    canvas.set_draw_color(Color::RGB(180, 100, 200));
                    canvas.clear();
                    assert!(drawing.draw(&FrameMeta::default(), id, 0));
                    assert_eq!(drawing.plugins.draws.running().count(), 3);
                    let pixels = canvas.read_pixels(None, PixelFormatEnum::RGB24)?;
                    canvas.present();
                    let viewport = drawing.plugins.viewport.ok_or("missing viewport")?;
                    assert_eq!(viewport.source, [0.25, 0.25, 0.5, 0.5]);
                    if !source || viewport.destination[2] == 0.5 {
                        // The presenter letterboxes the original 16:9
                        // crop into the allotted half of the window.
                        let target = if source {
                            [0., 0.25, 0.5, 0.5]
                        } else {
                            [0., 0., 1., 1.]
                        };
                        assert_eq!(viewport.destination, target);
                        break pixels;
                    }
                    assert!(Instant::now() < deadline, "second source did not arrive");
                    thread::sleep(Duration::from_millis(10));
                };
                let at = |x: u32, y: u32| {
                    let byte = ((y * W + x) * 3) as usize;
                    &pixels[byte..byte + 3]
                };
                let top = at(W * 3 / 4, H / 4);
                let bottom = at(W * 3 / 4, H * 3 / 4);
                let row = at(W / 2, H * 3 / 10);
                eprintln!(
                    "sandbox={sandbox} source={source} visible={visible} top={top:?} bottom={bottom:?} row={row:?}"
                );
                assert!(!drawing.plugins.redraw(3));
                let panels = &drawing.plugins.panels;
                assert_eq!(panels.len(), usize::from(visible));
                if visible {
                    assert!(panels[0].pointer && panels[0].focus);
                    assert_eq!(panels[0].image.is_some(), sandbox);
                    assert_eq!(row, [64, 128, 192]);
                }
                if source {
                    assert_eq!(top, [0, 192, 0]);
                    assert_eq!(bottom, [0, 0, 192]);
                } else {
                    assert_eq!(top, [180, 100, 200]);
                    assert_eq!(bottom, top);
                }
                if sandbox {
                    let reference: &Vec<u8> = &expected[step];
                    assert_eq!(pixels.len(), reference.len());
                    assert!(
                        pixels
                            .iter()
                            .zip(reference)
                            .all(|(a, b)| a.abs_diff(*b) <= 1)
                    );
                } else {
                    expected.push(pixels);
                }
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
mod presentation;

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires an isolated Scaler package and a GL presenter"]
fn throughput_scaler() -> Result<()> {
    #[link(name = "GL")]
    unsafe extern "C" {
        fn glFinish();
    }
    // A short reply alone is ambiguous. Software layers can use a
    // mapping too. Require successful GPU imports for each role.
    Factories::<VideoDraw>::take_shared_draws();
    let root = PathBuf::from(std::env::var("BENCH_ROOT")?).canonicalize()?;
    let res = std::env::var("BENCH_RES")?
        .split('x')
        .map(str::parse::<u32>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    assert!(res.len() == 4 && res.iter().all(|v| (256..=8192).contains(v) && v % 2 == 0));
    let paced = std::env::var_os("BENCH_PACED").is_some();
    let shared = std::env::var_os("STREAMING_REQUIRE_SHARED").is_some();
    let codec = std::env::var("BENCH_CODEC").unwrap_or_else(|_| "h264".into());
    assert!(matches!(codec.as_str(), "h264" | "hevc" | "av1"));
    assert!(codec == "h264" || std::env::var_os("BENCH_BITSTREAM").is_some());
    let profile = Profile::parse(&codec).unwrap();
    let mode = Mode {
        width: res[0],
        height: res[1],
        fps: 120,
    };
    let (w, h) = (res[2], res[3]);
    let wayland = std::env::var_os("BENCH_WAYLAND").is_some();
    let (sdl, mut canvas) = effects::presenter(w, h, wayland)?;
    // The tracker borrows the SDL window and must be dropped first.
    let mut display = wayland
        .then(|| presentation::Display::open(&sdl, canvas.window()))
        .transpose()?;
    assert_eq!(canvas.output_size()?, (w, h));
    let mut filters = Factories::<VideoFilter>::isolated_fixture(Slot::VideoFilter, &root)?;
    let mut draws = Factories::<VideoDraw>::isolated_fixture(Slot::VideoDraw, &root)?;
    filters.prepare_frame_copy(&mut draws, mode, profile)?;
    let mut filter = filters.filter(mode, profile)?;
    assert_eq!(filter.running().count(), 1);
    let mut drawing = GlDrawing::open(&canvas, draws, Factories::default(), mode, profile)?
        .ok_or("worker declined the OpenGL presenter")?;
    // A repeated preparation must neither import twice nor paint a frame.
    drawing.prepare_stream(&canvas);
    drawing.prepare_stream(&canvas);
    let prepared = Factories::<VideoDraw>::take_shared_draws();
    eprintln!(
        "PREPARED_GPU effect_pairs={} layer_textures={}",
        prepared.0, prepared.1
    );
    // Optionally load the two overlay libraries together with their input
    // and hook roles. Open Graphs through the real keyboard callback.
    let selection = std::env::var("BENCH_OVERLAYS").unwrap_or_else(|_| "absent".into());
    let visible = selection == "visible";
    assert!(matches!(
        selection.as_str(),
        "absent" | "hidden" | "visible"
    ));
    let mut keys = Plugins::<Desktop>::default();
    let mut hooks = Plugins::<Stream>::default();
    let mut nh = 0;
    let mut expected = 1;
    let toggle_graphs = |keys: &mut Plugins<Desktop>| {
        for down in [true, false] {
            let ev = FocusedEvent::shortcut(Scancode::S, down, w, h);
            for k in 0..2 {
                keys[k].map(&ev, &mut [InputReport::default(); 16]);
            }
        }
    };
    if selection != "absent" {
        keys = Factories::<Desktop>::isolated_fixture(Slot::Desktop, &root)?.desktop()?;
        hooks = Plugins::<Stream>::isolated_hooks(&root, mode)?;
        nh = hooks.running().count();
        assert!(nh > 0);
        assert_eq!(keys.running().count(), 2);
        expected = 3;
        if visible {
            toggle_graphs(&mut keys);
        }
    }
    let mut inputs = Vec::new();
    for phase in 0usize..8 {
        let mut yuv = vec![128; profile.size(mode)];
        for (y, row) in yuv[..mode.pixels()]
            .chunks_mut(mode.width as usize)
            .enumerate()
        {
            for (x, c) in row.iter_mut().enumerate() {
                *c = if ((x % (mode.width as usize / 2)).abs_diff(mode.width as usize / 4) < 48
                    || x.abs_diff(mode.width as usize * 5 / 8) < 48)
                    && y.abs_diff(mode.height as usize / 2) < 48
                {
                    if (x < mode.width as usize / 2) == phase.is_multiple_of(2) {
                        60
                    } else {
                        191
                    }
                } else {
                    16 + ((x * 3 + y * 5 + phase * 27 + (x * y % 97)) % 219) as u8
                };
            }
        }
        inputs.push(yuv);
    }
    // A length-prefixed clip exercises the hardware decoder. It starts
    // with a random access picture, has no frame reordering and
    // uses the same two alternating reference levels as the raw fixture.
    let mut decoder = if let Some(path) = std::env::var_os("BENCH_BITSTREAM") {
        let device = PathBuf::from(
            std::env::var_os("MOONLIGHT_TEST_RENDER_NODE").ok_or("specify a VA-API render node")?,
        );
        let pref = DecodePreference::vaapi(crate::VaapiDevice::Path(device), Some(&codec))?;
        eprintln!(
            "Hardware decode fixture: {codec}, {}x{}",
            mode.width, mode.height
        );
        let decoder = Decoder::selected(None, &pref, mode, DecoderPolicy::Hardware)?;
        assert!(decoder.hardware);
        let mut input = std::io::BufReader::new(std::fs::File::open(path)?);
        let mut units = Vec::new();
        while let Some(mut unit) = read_fixture_unit(&mut input, units.len() as u32)? {
            // The stock reader recognizes H.264 NAL types only. Other
            // benchmark clips must contain exactly one low-delay GOP.
            if codec != "h264" {
                unit.idr = units.is_empty();
            }
            units.push(unit);
        }
        assert!(!units.is_empty() && units[0].idr && units.len() % 2 == 0);
        let frame = decoder.frame();
        Some((decoder, units, frame))
    } else {
        None
    };
    let run_ms: u128 = std::env::var("BENCH_MS")?.parse()?;
    assert!((100..=600_000).contains(&run_ms));
    let target_frames = run_ms * 120 / 1000;
    // Do not grow timing buffers on a measured deadline.
    let capacity = target_frames as usize;
    let mut decode_times = Vec::with_capacity(capacity);
    let trace = std::env::var_os("BENCH_TRACE_STAGES").is_some();
    let mut stages = Vec::with_capacity(if trace { capacity } else { 0 });
    let creator = canvas.texture_creator();
    let mut picture = if decoder.is_some() || std::env::var_os("BENCH_PICTURE").is_some() {
        Some(creator.create_texture_streaming(PixelFormatEnum::IYUV, mode.width, mode.height)?)
    } else {
        None
    };
    let mut n = 0u32;
    let mut warmup = 10u32;
    let mut repaints = 0;
    let mut max_bytes = (0, 0);
    let mut updates = Vec::with_capacity(capacity);
    let verify = std::env::var_os("BENCH_VERIFY_PIXELS").is_some();
    if verify && ((w, h) != (3840, 2160) || decoder.is_none() || !visible) {
        return Err("per-frame checks require the 4K decode fixture with visible Graphs".into());
    }
    let mut pixels = Vec::with_capacity(if verify { capacity } else { 0 });
    let mut frames = Vec::with_capacity(capacity);
    let mut start = Instant::now();
    let mut counters = hooks::Counters::default();
    // SAFETY: read the SDK's monotonic clock used by the draw callbacks.
    let clock = || unsafe { ml_frame_clock() };
    loop {
        let phase = n as usize % 8;
        n += 1;
        let slot = u64::from(n.saturating_sub(warmup + 1));
        let due = |i| start + std::time::Duration::from_nanos(i * 1_000_000_000u64 / 120);
        if paced && n > warmup {
            std::thread::sleep(due(slot).saturating_duration_since(Instant::now()));
        }
        let check = n <= 2
            || n > warmup
                && if paced {
                    u128::from(slot) >= target_frames
                } else {
                    start.elapsed().as_millis() >= run_ms
                };
        let t = Instant::now();
        let mark = || if trace { t.elapsed().as_micros() } else { 0 };
        if let Some(display) = &mut display {
            display.poll()?;
        }
        let polled = mark();
        let at = clock();
        let mut meta = FrameMeta {
            tags: [n, n * 750, 1, 0],
            receive_us: at,
            reassembled_us: at,
            ..Default::default()
        };
        let (bytes, idr) = decoder.as_ref().map_or((32, 0), |(_, units, _)| {
            let unit = &units[(n - 1) as usize % units.len()];
            (unit.data.len() as u32, u32::from(unit.idr))
        });
        for k in 0..nh {
            hooks[k].dispatch(hooks::Event::Arrival(
                hooks::Arrival {
                    frame: n,
                    rtp: n * 750,
                    bytes,
                    idr,
                    rtt_ms: 12,
                    variance_ms: 1,
                    first_us: at,
                    assembled_us: at,
                },
                Vec::new(),
            ));
        }
        let arrival = mark();
        let mut submitted = arrival;
        let yuv = if let Some((decoder, units, frame)) = &mut decoder {
            let idx = (n - 1) as usize % units.len();
            let unit = &mut units[idx];
            unit.sequence = n;
            unit.rtp = n * 750;
            unit.receive_us = at;
            unit.reassembled_us = at;
            unit.source_us = u64::from(n) * 1_000_000 / 120;
            let metadata = decoder.metadata(unit)?;
            decoder.send(unit, metadata)?;
            submitted = mark();
            assert!(matches!(
                decoder.receive(frame, Some(unit))?,
                DecodeOutput::Frame
            ));
            assert_eq!(frame.1.tags[0], n);
            meta = frame.1;
            if n > warmup && !check {
                decode_times.push(t.elapsed().as_micros());
            }
            &mut frame.0
        } else {
            meta.decode_submit_us = clock();
            &mut inputs[phase]
        };
        let received = mark();
        let output_us = clock();
        counters.assembled += 1;
        counters.decoded += 1;
        counters.wire_bytes += u64::from(bytes);
        counters.decode_us += output_us.saturating_sub(meta.decode_submit_us);
        for k in 0..nh {
            hooks[k].dispatch(hooks::Event::Decoded(hooks::Decoded {
                frame: n,
                rtp: n * 750,
                submitted_us: meta.decode_submit_us,
                output_us,
            }));
            if n.is_multiple_of(12) {
                hooks[k].counters(|| counters);
            }
        }
        let notified = mark();
        filter[0].filter(yuv, &meta)?;
        let a = t.elapsed().as_micros();
        if trace && n > warmup && !check {
            stages.push((
                n,
                polled,
                arrival - polled,
                submitted - arrival,
                received - submitted,
                notified - received,
                a - notified,
            ));
        }
        Factories::<VideoDraw>::take_draw_traffic();
        canvas.set_draw_color(Color::RGB(0, 128, 0));
        if let Some(texture) = &mut picture {
            texture.update(None, yuv, mode.width as usize)?;
            canvas.clear();
            canvas.copy(texture, None, None)?;
        } else {
            canvas.clear();
        }
        assert!(drawing.draw(&meta, n as u64, 0));
        assert_eq!(
            drawing.plugins.effect_result, 1,
            "expected active Scaler on frame {n}"
        );
        assert_eq!(drawing.plugins.draws.running().count(), expected);
        let b = t.elapsed().as_micros();
        let (calls, tx, rx) = Factories::<VideoDraw>::take_draw_traffic();
        if n == 2 {
            eprintln!("draw IPC: {calls} calls, {tx} sent, {rx} received");
        }
        let (shown, changed) = drawing.plugins.layer_stats;
        assert_eq!(calls, expected);
        if n > warmup && !check {
            assert_eq!(
                shown,
                usize::from(visible),
                "unexpected overlay count on frame {n}"
            );
            repaints += changed;
            if changed != 0 {
                updates.push(slot + 1);
            }
            max_bytes = (tx.max(max_bytes.0), rx.max(max_bytes.1));
        }
        if shared {
            assert!(
                calls > 0 && tx < 4096 && rx < 4096,
                "unexpected draw IPC {calls} {tx} {rx}"
            );
        }
        if verify && n > warmup && !check {
            pixels.push(presentation::Pixels::read(&canvas, n, changed > 0)?);
        }
        let mut reference = None;
        if check {
            let pixels = canvas.read_pixels(None, PixelFormatEnum::RGB24)?;
            if n > warmup
                && let Some(dir) = std::env::var_os("STREAMING_DRAW_RECORD")
            {
                use std::io::Write;
                let mut ppm = std::fs::File::create(PathBuf::from(dir).join("bench.ppm"))?;
                write!(ppm, "P6\n{w} {h}\n255\n")?;
                ppm.write_all(&pixels)?;
            }
            // Keep both reference patches clear of the right-hand graph.
            for (x, low) in [
                (w / 4, phase.is_multiple_of(2)),
                (5 * w / 8, !phase.is_multiple_of(2)),
            ] {
                let i = ((h / 2 * w + x) * 3) as usize;
                let band = if low { 44..=58 } else { 197..=211 };
                assert!(
                    pixels[i..i + 3].iter().all(|v| band.contains(v)),
                    "wrong pixels {:?}",
                    &pixels[i..i + 3]
                );
            }
            if visible && n > warmup {
                reference = Some(pixels);
            }
        }
        if let Some(display) = &display {
            display.request(n);
        }
        let present_us = clock();
        canvas.present();
        let observed_us = clock();
        if let Some(display) = &display {
            display.submitted();
        }
        // SAFETY: the presenter still owns the current GL context. Include its GPU work.
        unsafe { glFinish() };
        // Deliver actual submit and present-call samples. Score compositor
        // feedback separately, since it arrives after the swap returns.
        for k in 0..nh {
            for kind in [0, 3] {
                hooks[k].dispatch(hooks::Event::Presentation(hooks::Presentation {
                    kind,
                    frame: n,
                    rtp: n * 750,
                    id: u64::from(n),
                    time_us: present_us,
                    observed_us,
                    accepted: 1,
                    ..Default::default()
                }));
            }
        }
        let done = Instant::now();
        let c = done.duration_since(t).as_micros();
        if n == warmup && visible && shown == 0 {
            assert!(start.elapsed().as_secs() < 5, "Graphs never appeared");
            warmup += 1;
        } else if n == warmup {
            start = Instant::now();
        }
        if n > warmup {
            if check {
                if let Some(display) = display.take() {
                    display.finish(n, warmup)?;
                }
                // Outside the timed run, hide through the real shortcut
                // and recompose the same frame. Check actual pixel changes
                // in the default right-hand Graphs area.
                if let Some(with_overlay) = reference {
                    toggle_graphs(&mut keys);
                    let deadline = Instant::now() + std::time::Duration::from_secs(2);
                    loop {
                        canvas.clear();
                        if let Some(texture) = &picture {
                            canvas.copy(texture, None, None)?;
                        }
                        assert!(drawing.draw(&meta, n as u64, 0));
                        assert_eq!(drawing.plugins.effect_result, 1);
                        if drawing.plugins.layer_stats.0 == 0 {
                            break;
                        }
                        assert!(Instant::now() < deadline, "Graphs did not close");
                        canvas.present();
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    let plain = canvas.read_pixels(None, PixelFormatEnum::RGB24)?;
                    let mut changes = [0usize; 2];
                    for (i, (on, off)) in with_overlay
                        .as_chunks::<3>()
                        .0
                        .iter()
                        .zip(plain.as_chunks::<3>().0)
                        .enumerate()
                    {
                        if on.iter().zip(off).any(|(&a, &b)| a.abs_diff(b) > 8) {
                            changes[usize::from(i % w as usize >= (w / 2) as usize)] += 1;
                        }
                    }
                    eprintln!("GRAPH_PIXELS left={} right={}", changes[0], changes[1]);
                    assert!(
                        changes[1] > 1_000 && changes[1] > changes[0],
                        "no visible graph"
                    );
                }
                break;
            }
            let completed = done.duration_since(start).as_nanos();
            frames.push((
                a,
                b - a,
                c - b,
                c,
                completed,
                drawing.plugins.callback_times,
            ));
        }
    }
    assert!(!frames.is_empty());
    let later = Factories::<VideoDraw>::take_shared_draws();
    let (effects, layers) = (prepared.0 + later.0, prepared.1 + later.1);
    eprintln!("SHARED_GPU effect_pairs={effects} layer_textures={layers}");
    if shared {
        assert_eq!(later, (0, 0), "texture import on the playback path");
        assert_eq!(effects, 1);
        assert_eq!(layers, expected - 1);
    }
    if visible && std::env::var_os("STREAMING_REQUIRE_MAPPED_LAYER").is_some() {
        assert_eq!(layers, 0, "expected software overlay");
        assert!(effects > 0 && max_bytes.1 < 4096);
    }
    assert_eq!(keys.running().count(), if expected == 3 { 2 } else { 0 });
    assert_eq!(hooks.running().count(), nh);
    eprintln!(
        "OVERLAYS {selection} frames={} hooks={nh} updates={repaints} max_sent={} max_received={}",
        frames.len(),
        max_bytes.0,
        max_bytes.1
    );
    if visible {
        assert!(
            repaints as u128 + 1 >= run_ms * 4 / 1000,
            "Graphs stopped repainting"
        );
    }
    if let Some((decoder, _, _)) = decoder {
        assert_eq!(decode_times.len(), frames.len());
        let counts = decoder.surface_counts();
        eprintln!("VA-API acquired={} released={}", counts.0, counts.1);
        assert_eq!(counts, (u64::from(n), u64::from(n)));
        for us in decode_times {
            eprintln!("DECODE {us}");
        }
    }
    if trace {
        assert_eq!(stages.len(), frames.len());
        for (id, poll, arrival, submit, receive, hooks, filter) in stages {
            eprintln!("INPUT_STAGE {id} {poll} {arrival} {submit} {receive} {hooks} {filter}");
        }
    }
    if verify {
        assert_eq!(pixels.len(), frames.len());
        for pixel in pixels {
            pixel.report();
        }
    }
    for i in updates {
        eprintln!("UPDATE {i}");
    }
    let missed = frames
        .iter()
        .enumerate()
        .filter(|(i, r)| r.4 * 120 > (*i as u128 + 1) * 1_000_000_000)
        .count();
    if paced {
        eprintln!("DEADLINES 120Hz missed={missed}");
    }
    for (a, b, c, total, elapsed, [effect, layer1, layer2]) in frames {
        let micros = elapsed / 1000;
        eprintln!("SAMPLE {a} {b} {c} {total} {micros} {effect} {layer1} {layer2} {elapsed}");
    }
    if std::env::var_os("BENCH_REQUIRE_120").is_some() {
        assert!(paced);
        assert_eq!(u128::from(n - warmup - 1), target_frames);
        assert_eq!(missed, 0);
    }
    Ok(())
}

// Unlike the paired Scaler, Warm reads the supplied picture. Exercise both
// directions on every frame and replace both allocations on each resize.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires isolated workers, offscreen GL and the SDK Warm sample"]
fn isolated_draw_texture_resize() -> Result<()> {
    let root = tempfile::tempdir()?;
    Factories::<VideoDraw>::draw_package(root.path(), "warm")?;
    let (_sdl, mut canvas) = effects::offscreen(W, H)?;
    let mut drawing = open(&canvas, root.path())?;
    let shared = std::env::var_os("STREAMING_REQUIRE_SHARED").is_some();
    let mut id = 0;
    for (w, h) in [(W, H), (W / 2, H / 2), (W, H)] {
        canvas.window_mut().set_size(w, h)?;
        canvas.present();
        assert_eq!(canvas.output_size()?, (w, h));
        for b in [200, 30] {
            id += 1;
            canvas.set_draw_color(Color::RGB(180, 100, b));
            canvas.clear();
            Factories::<VideoDraw>::take_draw_traffic();
            assert!(drawing.draw(&FrameMeta::default(), id, 0));
            assert_eq!(drawing.plugins.draws.running().count(), 1);
            let (calls, tx, rx) = Factories::<VideoDraw>::take_draw_traffic();
            assert_eq!(calls, 1);
            if shared {
                assert!(tx < 4096 && rx < 4096);
            } else {
                let size = (w * h * 4) as usize;
                assert!(tx >= size && rx >= size);
            }
            let output = canvas.read_pixels(None, PixelFormatEnum::RGB24)?;
            assert!(
                output
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .all(|rgb| *rgb == [180, 100, b / 2])
            );
            canvas.present();
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires isolated workers, cc and an offscreen GL presenter"]
fn isolated_draw_overlay_pixels() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    Factories::<VideoDraw>::take_shared_draws();
    Factories::<VideoDraw>::draw_fixture(tmp.path(), "marker")?;
    let (_sdl, mut canvas) = effects::offscreen(3840, 2160)?;
    let mut drawing = open(&canvas, tmp.path())?;
    let shared = std::env::var_os("STREAMING_REQUIRE_SHARED").is_some();
    // Start with small inline updates, then exercise mapped pixel output
    // before and after a full UHD resize. This clip at 3840x2160 no
    // longer fits the mapping negotiated on the first 512x512 canvas.
    let mut mapped = false;
    let sizes = [(512, 256), (256, 512), (512, 512), (3840, 2160), (512, 256)];
    for (w, h) in sizes {
        canvas.window_mut().set_size(w, h)?;
        canvas.present();
        assert_eq!(canvas.output_size()?, (w, h));
        for id in 1..=8 {
            let frame = FrameMeta {
                tags: [id, id * 1500, 1, 0],
                ..Default::default()
            };
            Factories::<VideoDraw>::take_draw_traffic();
            let output = screen(&mut canvas, &mut drawing, &frame)?;
            let (calls, tx, rx) = Factories::<VideoDraw>::take_draw_traffic();
            assert_eq!(calls, 1);
            assert!(tx < 512);
            let rect = (w / 2 + 2) as usize * (h / 4 + 2) as usize * 4;
            if !shared && w * h == 512 * 512 && id == 1 {
                // Old kernels without sealed mappings keep byte transport.
                mapped = rx < 128;
                if std::env::var_os("STREAMING_REQUIRE_MAPPED_LAYER").is_some() {
                    assert!(mapped, "software overlay did not use the pixel mapping");
                }
            }
            if shared || mapped || (3..=6).contains(&id) {
                assert!(rx < 128, "unexpected overlay pixels on frame {id}");
            } else {
                assert!((rect..rect + 128).contains(&rx));
            }
            let top = if id == 1 || id == 7 { h / 8 } else { h * 5 / 8 };
            let ink = match id {
                1 => [255, 0, 0],
                7 => [255, 0, 255],
                _ => [0, 255, 0],
            };
            for (i, &pixel) in output.as_chunks::<3>().0.iter().enumerate() {
                let (x, y) = (i as u32 % w, i as u32 / w);
                let inside = (id <= 3 || id == 7 && x < w / 2)
                    && (w / 4..3 * w / 4).contains(&x)
                    && (top..top + h / 4).contains(&y);
                assert_eq!(
                    pixel,
                    if inside { ink } else { [0, 128, 0] },
                    "frame {id}, x={x}, y={y}"
                );
            }
        }
    }
    if shared {
        assert_eq!(
            Factories::<VideoDraw>::take_shared_draws(),
            (0, sizes.len())
        );
    }
    Ok(())
}

// Save settings through the ordinary SDK manager in an empty temporary
// profile. No library, manifest, active user setting or permission changes.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires a released Scaler in STREAMING_TEST_PLUGINS and offscreen GL"]
fn isolated_scaler_settings() -> Result<()> {
    let (_sdl, mut canvas) = effects::offscreen(W, H)?;
    scaler_settings(&mut canvas)
}

fn scaler_settings(canvas: &mut Canvas<Window>) -> Result<()> {
    use streaming_client_plugins::{Config, Manager, Paths};
    const OWNER: &str = "core.video-draw.xanderfrangos.scaler";
    let root = PathBuf::from(
        std::env::var_os("STREAMING_TEST_PLUGINS").ok_or("set STREAMING_TEST_PLUGINS")?,
    )
    .join("scaler/core-plugins");
    let tmp = tempfile::tempdir()?;
    let manager = Manager::new(
        "test.viewer",
        "1.0.0",
        Paths {
            private_data: Some(tmp.path().into()),
            bundled_plugins: Some(root),
        },
    )?;
    let run = |upscaler: &str,
               sharpness: u32,
               debanding: &str,
               dithering: &str,
               temporal: bool,
               canvas: &mut Canvas<Window>|
     -> Result<Vec<u8>> {
        let state = manager.state()?;
        let page = state["settings"]["pages"]
            .as_array()
            .ok_or("missing settings")?
            .iter()
            .find(|p| p["id"] == OWNER)
            .ok_or("missing Scaler page")?;
        let revision = page["revision"]
            .as_str()
            .ok_or("missing settings revision")?;
        let mut config: Config = serde_json::from_value(page["config"].clone())?;
        config.insert("upscaler".into(), upscaler.into());
        config.insert("fsr1_sharpness".into(), sharpness.into());
        config.insert("mako_sharpness".into(), sharpness.into());
        config.insert("debanding".into(), debanding.into());
        config.insert("dithering".into(), dithering.into());
        config.insert("temporal".into(), temporal.into());
        manager.save_settings(OWNER, revision, &config)?;
        let mut prefs = manager.preferences();
        let mut filters = Factories::<VideoFilter>::isolated_selection(
            Slot::VideoFilter,
            prefs.arrange(Slot::VideoFilter)?,
        )?;
        let selected = prefs.arrange(Slot::VideoDraw)?;
        assert_eq!(selected.plugins.len(), 1);
        assert_eq!(selected.plugins[0].config, config);
        let mut draws = Factories::<VideoDraw>::isolated_selection(Slot::VideoDraw, selected)?;
        filters.prepare_frame_copy(&mut draws, MODE, Profile::H264)?;
        let mut filters = filters.filter(MODE, Profile::H264)?;
        assert_eq!(filters.running().count(), 1);
        let mut drawing =
            GlDrawing::open(canvas, draws, Factories::default(), MODE, Profile::H264)?
                .ok_or("missing Scaler effect")?;
        let mut frame = vec![128; Profile::H264.size(MODE)];
        // Include soft gradients with steps, slanted edges and broad plateaus.
        for (i, value) in frame[..MODE.pixels()].iter_mut().enumerate() {
            let (x, y) = (i % MODE.width as usize, i / MODE.width as usize);
            *value = if y < 80 {
                48 + (x / 8 * 2) as u8
            } else if (x * 2 + y * 3) % 61 < 30 {
                52
            } else {
                192
            };
        }
        #[cfg(target_os = "linux")]
        Factories::<VideoDraw>::take_shared_draws();
        let mut previous = Vec::new();
        for id in 1..=3 {
            let meta = FrameMeta {
                tags: [id, id * 1500, 1, 0],
                ..Default::default()
            };
            filters[0].filter(&mut frame, &meta)?;
            let current = screen(canvas, &mut drawing, &meta)?;
            assert!(current.as_chunks::<3>().0.iter().all(|p| *p != [0, 128, 0]));
            if temporal && id == 3 {
                assert!(previous != current, "expected a changing dither pattern");
            }
            previous = current;
        }
        #[cfg(target_os = "linux")]
        if std::env::var_os("STREAMING_REQUIRE_SHARED").is_some() {
            assert_eq!(Factories::<VideoDraw>::take_shared_draws(), (1, 0));
        }
        eprintln!(
            "Scaler {upscaler}, sharpness {sharpness}, {debanding}, {dithering}, temporal={temporal}"
        );
        Ok(previous)
    };
    let mut previous = run("FSR1", 0, "Off", "Off", false, canvas)?;
    for (mode, sharp, band, dither, temporal) in [
        ("FSR1", 100, "Off", "Off", false),
        ("MAKO", 100, "Off", "Off", false),
        ("MAKO", 0, "Off", "Off", false),
        ("MAKO", 0, "Strong", "Off", false),
        ("MAKO", 0, "Strong", "Fast", false),
        ("MAKO", 0, "Strong", "Balanced", false),
        ("MAKO", 0, "Strong", "Balanced", true),
        ("Off", 0, "Strong", "Balanced", false),
    ] {
        let next = run(mode, sharp, band, dither, temporal, canvas)?;
        let changed = previous.iter().zip(&next).filter(|(a, b)| a != b).count();
        eprintln!("{changed} RGB values changed");
        assert!(changed > 0, "setting had no visible effect");
        previous = next;
    }
    // With no compatible shader pack, the provider must retain the other
    // effects and allow ordinary scaling. A local pack can be tested with
    // the same fixture without shipping any third-party shader code.
    let ls1 = run("LS1", 0, "Strong", "Balanced", false, canvas)?;
    record("scaler-ordinary", &previous)?;
    record("scaler-resource", &ls1)?;
    let differences = ls1.iter().zip(&previous).filter(|(a, b)| a != b).count();
    eprintln!("LS1 versus ordinary scaling: {differences} changed RGB values");
    if std::env::var_os("STREAMING_REQUIRE_LS1").is_some() {
        assert!(
            differences > 1000,
            "the installed shader pack was not applied"
        );
    } else if std::env::var_os("STREAMING_DRAW_RESOURCES").is_none() {
        assert_eq!(differences, 0, "unavailable shaders disturbed the fallback");
    }
    Ok(())
}

// Exercise the exact legacy export through the trusted viewer's control
// path. The test's reviewer requests more fields than a typical menu.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires Scaler in STREAMING_TEST_PLUGINS and offscreen GL"]
fn isolated_published_draw_settings() -> Result<()> {
    use std::sync::{Arc, atomic::AtomicBool};
    use streaming_client_plugins::{Manager, Paths, viewer::LiveRequest};
    let root = PathBuf::from(std::env::var("STREAMING_TEST_PLUGINS")?).join("scaler/core-plugins");
    let tmp = tempfile::tempdir()?;
    let paths = Paths {
        private_data: Some(tmp.path().into()),
        bundled_plugins: Some(root.clone()),
    };
    let (_sdl, mut canvas) = effects::offscreen(W, H)?;
    let mut filters = Factories::<VideoFilter>::isolated_fixture(Slot::VideoFilter, &root)?;
    let mut draws = Factories::<VideoDraw>::isolated_fixture(Slot::VideoDraw, &root)?;
    filters.prepare_frame_copy(&mut draws, MODE, Profile::H264)?;
    let mut filters = filters.filter(MODE, Profile::H264)?;
    let mut drawing = GlDrawing::open(&canvas, draws, Factories::default(), MODE, Profile::H264)?
        .ok_or("missing paired effect")?;
    let live = drawing.plugins.draws[0]
        .module()
        .live
        .clone()
        .ok_or("no published settings")?;
    let mut yuv = vec![128; Profile::H264.size(MODE)];
    for (i, value) in yuv[..MODE.pixels()].iter_mut().enumerate() {
        let (x, y) = (i % MODE.width as usize, i / MODE.width as usize);
        *value = if y < 80 {
            48 + (x / 8 * 2) as u8
        } else if (x * 2 + y * 3) % 61 < 30 {
            52
        } else {
            192
        };
    }
    let mut show = |id| -> Result<Vec<u8>> {
        let meta = FrameMeta {
            tags: [id, id * 1500, 1, 0],
            ..Default::default()
        };
        filters[0].filter(&mut yuv, &meta)?;
        screen(&mut canvas, &mut drawing, &meta)
    };
    let mut last = show(1)?;
    assert_eq!(last, show(2)?);
    for (i, (key, value)) in [
        ("fsr1_sharpness", serde_json::json!(100)),
        ("upscaler", serde_json::json!("MAKO")),
        ("mako_sharpness", serde_json::json!(0)),
        ("debanding", serde_json::json!("Strong")),
        ("dithering", serde_json::json!("Fast")),
        ("dithering", serde_json::json!("Balanced")),
        ("temporal", serde_json::json!(true)),
    ]
    .into_iter()
    .enumerate()
    {
        let control = live.clone();
        let paths = paths.clone();
        std::thread::spawn(move || -> Result<()> {
            let manager = Manager::new("test.viewer", "1.0.0", paths)?;
            let request = [LiveRequest {
                contract: "video-draw/1".into(),
                key: key.into(),
            }]
            .into_iter()
            .collect();
            let mut fields = control.fields(&manager, &request)?;
            assert_eq!(fields.len(), 1);
            let field = fields.pop().unwrap();
            assert_eq!(field.key, key);
            let revoked = Arc::new(AtomicBool::new(true));
            assert!(
                control
                    .save(&manager, &field, &value, revoked, || true)
                    .is_err()
            );
            assert!(control.save(&manager, &field, &value, Arc::default(), || true)?);
            // The revision before saving cannot be used twice.
            assert!(
                control
                    .save(&manager, &field, &value, Arc::default(), || true)
                    .is_err()
            );
            let saved = control.fields(&manager, &request)?;
            assert_eq!(saved[0].value, value);
            Ok(())
        })
        .join()
        .unwrap()?;
        let next = show(3 + i as u32)?;
        let changed = last
            .chunks_exact(3)
            .zip(next.chunks_exact(3))
            .filter(|(a, b)| a != b)
            .count();
        eprintln!("live {key} changed {changed} pixels");
        assert!(changed > 0);
        last = next;
    }
    assert_ne!(last, show(10)?);
    drop(drawing);
    assert!(!live.editable());
    assert!(
        live.apply("upscaler", &serde_json::json!("FSR1"), Arc::default())
            .is_err()
    );
    Ok(())
}
