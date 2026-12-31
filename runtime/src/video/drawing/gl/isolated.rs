//! Linux, run alone with SDL_VIDEODRIVER=offscreen LIBGL_ALWAYS_SOFTWARE=1
//! STREAMING_TEST_PLUGINS=/absolute/path/to/tsuki-plugins/build/out and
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

#[test]
#[ignore = "requires external paired scaler fixture in STREAMING_TEST_PLUGINS"]
fn isolated_paired_scaler() -> Result<()> {
    let root = PathBuf::from(std::env::var("STREAMING_TEST_PLUGINS")?);
    let (_sdl, mut canvas) = effects::offscreen(W, H)?;
    scaler(&mut canvas, &root.join("scaler/core-plugins"))
}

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

fn overlay(canvas: &mut Canvas<Window>, root: &Path, menu: bool) -> Result<()> {
    let mut drawing = open(canvas, root)?;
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
                    record(name, &pixels)?;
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
    Ok(())
}

#[test]
#[ignore = "requires Linux SDK sandbox, desktop GL 3.3 and the external tsuki-plugins fixture"]
fn isolated_draw_plugins() -> Result<()> {
    draw_fixtures(true)
}

#[test]
#[ignore = "requires the isolated controller and graphs fixtures, independent of picture effects"]
fn isolated_draw_overlays() -> Result<()> {
    draw_fixtures(false)
}

fn draw_fixtures(include_scaler: bool) -> Result<()> {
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
    if include_scaler {
        scaler(&mut canvas, &root.join("scaler/core-plugins"))?;
    }
    overlay(&mut canvas, &root.join("controllers/core-plugins"), true)?;
    overlay(&mut canvas, &root.join("graphs/core-plugins"), false)?;
    Ok(())
}

// A separate test because this one deliberately runs the same two example
// binaries in native mode too. Never load the external package fixtures here.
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

#[path = "viewer_menu.rs"]
mod viewer_menu;

// The same binaries provide a source, independent crop and placement
// callbacks, a cached layer and a second layer sharing its input half.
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

#[test]
#[ignore = "requires an isolated Scaler package and an offscreen GL presenter"]
fn throughput_scaler() -> Result<()> {
    #[link(name = "GL")]
    unsafe extern "C" {
        fn glFinish();
    }
    let root = PathBuf::from(std::env::var("BENCH_ROOT")?).canonicalize()?;
    let res = std::env::var("BENCH_RES")?
        .split('x')
        .map(str::parse::<u32>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    assert!(res.len() == 4 && res.iter().all(|v| (256..=8192).contains(v) && v % 2 == 0));
    let paced = std::env::var_os("BENCH_PACED").is_some();
    let shared = std::env::var_os("STREAMING_REQUIRE_SHARED").is_some();
    let mode = Mode {
        width: res[0],
        height: res[1],
        fps: 120,
    };
    let (w, h) = (res[2], res[3]);
    let (_sdl, mut canvas) = effects::offscreen(w, h)?;
    assert_eq!(canvas.output_size()?, (w, h));
    let mut filters = Factories::<VideoFilter>::isolated_fixture(Slot::VideoFilter, &root)?;
    let mut draws = Factories::<VideoDraw>::isolated_fixture(Slot::VideoDraw, &root)?;
    filters.prepare_frame_copy(&mut draws, mode, Profile::H264)?;
    let mut filter = filters.filter(mode, Profile::H264)?;
    assert_eq!(filter.running().count(), 1);
    let mut drawing = GlDrawing::open(&canvas, draws, Factories::default(), mode, Profile::H264)?
        .ok_or("worker declined the OpenGL presenter")?;
    let mut inputs = Vec::new();
    for phase in 0..8 {
        let mut yuv = vec![128; Profile::H264.size(mode)];
        for (y, row) in yuv[..mode.pixels()]
            .chunks_mut(mode.width as usize)
            .enumerate()
        {
            for (x, c) in row.iter_mut().enumerate() {
                *c = if (x % (mode.width as usize / 2)).abs_diff(mode.width as usize / 4) < 48
                    && y.abs_diff(mode.height as usize / 2) < 48
                {
                    if (x < mode.width as usize / 2) == (phase % 2 == 0) {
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
    let run_ms: u128 = std::env::var("BENCH_MS")?.parse()?;
    assert!((100..=600_000).contains(&run_ms));
    let target_frames = run_ms * 120 / 1000;
    let mut n = 0u32;
    let mut frames = Vec::new();
    let mut start = Instant::now();
    loop {
        let phase = n as usize % 8;
        n += 1;
        let meta = FrameMeta {
            tags: [n, n * 750, 1, 0],
            ..Default::default()
        };
        let slot = u64::from(n.saturating_sub(11));
        let due = |i| start + std::time::Duration::from_nanos(i * 1_000_000_000u64 / 120);
        if paced && n > 10 {
            std::thread::sleep(due(slot).saturating_duration_since(Instant::now()));
        }
        let check = n <= 2
            || n > 10
                && if paced {
                    u128::from(slot) >= target_frames
                } else {
                    start.elapsed().as_millis() >= run_ms
                };
        let t = Instant::now();
        filter[0].filter(&mut inputs[phase], &meta)?;
        let a = t.elapsed().as_micros();
        Factories::<VideoDraw>::take_draw_traffic();
        canvas.set_draw_color(Color::RGB(0, 128, 0));
        canvas.clear();
        assert!(drawing.draw(&meta, n as u64, 0));
        assert_eq!(drawing.plugins.draws.running().count(), 1);
        let b = t.elapsed().as_micros();
        let (calls, tx, rx) = Factories::<VideoDraw>::take_draw_traffic();
        if n == 2 {
            eprintln!("draw IPC: {calls} calls, {tx} sent, {rx} received");
        }
        if shared {
            assert!(
                calls > 0 && tx < 4096 && rx < 4096,
                "unexpected draw IPC {calls} {tx} {rx}"
            );
        }
        if check {
            let pixels = canvas.read_pixels(None, PixelFormatEnum::RGB24)?;
            for (x, low) in [(w / 4, phase % 2 == 0), (3 * w / 4, phase % 2 == 1)] {
                let i = ((h / 2 * w + x) * 3) as usize;
                let band = if low { 44..=58 } else { 197..=211 };
                assert!(
                    pixels[i..i + 3].iter().all(|v| band.contains(v)),
                    "wrong pixels {:?}",
                    &pixels[i..i + 3]
                );
            }
        }
        canvas.present();
        // SAFETY: the offscreen presenter still owns the current GL context. Include its GPU work.
        unsafe { glFinish() };
        let c = t.elapsed().as_micros();
        if n == 10 {
            start = Instant::now();
        }
        if n > 10 {
            if check {
                break;
            }
            let completed = start.elapsed().as_micros();
            frames.push((a, b - a, c - b, c, completed));
        }
    }
    assert!(!frames.is_empty());
    for (a, b, c, total, elapsed) in frames {
        eprintln!("SAMPLE {a} {b} {c} {total} {elapsed}");
    }
    Ok(())
}

// Unlike the paired Scaler, Warm reads the supplied picture. Exercise both
// directions on every frame and replace both allocations on each resize.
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
            assert!(output.chunks_exact(3).all(|rgb| rgb == [180, 100, b / 2]));
            canvas.present();
        }
    }
    Ok(())
}
