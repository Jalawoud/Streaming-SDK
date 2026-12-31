//! Linux headless qualification. Build one external shared library, then use
//! the actual package loader, active grants, worker and presentation stage.
use super::*;
use crate::plugins::packaged::Slot;
use std::ffi::CStr;
use streaming_client_plugins::{Manager, Paths, viewer::LiveRequest};

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const MODE: Mode = Mode {
    width: WIDTH / 2,
    height: HEIGHT / 2,
    fps: 60,
};

#[link(name = "GL")]
unsafe extern "C" {
    fn glGetString(name: u32) -> *const c_char;
    fn glGenQueries(n: i32, ids: *mut u32);
    fn glBeginQuery(target: u32, id: u32);
    fn glEndQuery(target: u32);
    fn glGetQueryObjectui64v(id: u32, pname: u32, result: *mut u64);
    fn glDeleteQueries(n: i32, ids: *const u32);
    fn glFinish();
    fn glGetError() -> u32;
}

fn video() -> Result<(sdl2::Sdl, Canvas<Window>)> {
    offscreen(WIDTH, HEIGHT)
}

pub(super) fn offscreen(width: u32, height: u32) -> Result<(sdl2::Sdl, Canvas<Window>)> {
    presenter(width, height, false)
}

pub(super) fn presenter(
    width: u32,
    height: u32,
    wayland: bool,
) -> Result<(sdl2::Sdl, Canvas<Window>)> {
    let sdl = sdl2::init()?;
    let video = sdl.video()?;
    let mut window = video.window("SDK graphics test", width, height);
    if wayland {
        assert_eq!(video.current_video_driver(), "wayland");
        window.fullscreen_desktop();
    } else {
        window.hidden();
    }
    let window = window.opengl().build()?;
    let index = sdl2::render::drivers()
        .position(|d| d.name == "opengl")
        .ok_or("no GL driver")?;
    let mut builder = window.into_canvas().index(index as u32).accelerated();
    if wayland {
        builder = builder.present_vsync();
    }
    let mut canvas = builder.build()?;
    canvas.present();
    // SAFETY: the SDL renderer owns a current desktop GL context. The
    // returned string is read while that context remains current.
    let renderer = unsafe {
        let ptr = glGetString(0x1f01);
        assert!(!ptr.is_null());
        CStr::from_ptr(ptr).to_string_lossy()
    };
    let lower = renderer.to_ascii_lowercase();
    let software = ["llvmpipe", "softpipe", "software", "swrast", "swiftshader"]
        .iter()
        .any(|s| lower.contains(s));
    let hardware = !software
        && ["nvidia", "intel", "radeon", "amd ", "nouveau"]
            .iter()
            .any(|s| lower.contains(s));
    eprintln!("GL renderer={renderer}, software={software}, recognized hardware={hardware}");
    if std::env::var_os("STREAMING_REQUIRE_HARDWARE").is_some() {
        assert!(
            hardware,
            "hardware qualification requires a recognized physical renderer"
        );
    }
    if std::env::var_os("STREAMING_REQUIRE_SOFTWARE").is_some() {
        assert!(software, "expected a software GL renderer");
    }
    Ok((sdl, canvas))
}

fn frame() -> Frame {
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
    Frame(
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

fn thread_us() -> i64 {
    let mut clock = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: a valid writable timespec and the calling thread's CPU clock.
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut clock) },
        0
    );
    let micros = i128::from(clock.tv_sec) * 1_000_000 + i128::from(clock.tv_nsec) / 1_000;
    i64::try_from(micros).expect("thread CPU time in microseconds")
}

const FRAMES: u64 = 24;
const BATCHES: usize = 7;

// Test process only. The supervisor can launch from a helper thread,
// and bubblewrap may use a monitor and a nested PID namespace. Inspect
// only this isolated fixture's own descendants. Shared pages can appear
// in several processes, so report individual resident sizes.
fn resident_children() -> Vec<u64> {
    let mut pending = vec![std::process::id()];
    let mut sizes = Vec::new();
    while let Some(parent) = pending.pop() {
        let Ok(tasks) = std::fs::read_dir(format!("/proc/{parent}/task")) else {
            continue;
        };
        for task in tasks.flatten() {
            let Ok(children) = std::fs::read_to_string(task.path().join("children")) else {
                continue;
            };
            for child in children
                .split_whitespace()
                .filter_map(|s| s.parse::<u32>().ok())
            {
                let Ok(status) = std::fs::read_to_string(format!("/proc/{child}/status")) else {
                    continue;
                };
                let number = |field: &str| {
                    status
                        .lines()
                        .find(|s| s.starts_with(field))?
                        .split_whitespace()
                        .nth(1)?
                        .parse::<u64>()
                        .ok()
                };
                if number("PPid:") != Some(u64::from(parent)) {
                    continue;
                }
                if let Some(kib) = number("VmRSS:") {
                    sizes.push(kib);
                }
                if pending.len() + sizes.len() > 32 {
                    return sizes;
                }
                pending.push(child);
            }
        }
    }
    sizes
}

fn measure<const N: usize>(
    labels: [&str; N],
    mut render: impl FnMut(usize, u64) -> Result<()>,
) -> Result<(usize, usize, usize)> {
    for mode in 0..N {
        for i in 1..=8 {
            render(mode, i)?;
        }
    }
    let mut wall_us = [[0u64; BATCHES]; N];
    let mut cpu_us = [[0i64; BATCHES]; N];
    let mut gl_ns = [[0u64; BATCHES]; N];
    Factories::<VideoDraw>::take_draw_traffic();
    for batch in 0..BATCHES {
        // Alternate which presenter goes first. A GPU can change clock
        // state in the time that it takes to launch a separate worker.
        for turn in 0..N {
            let mode = (turn + batch) % N;
            let mut query = 0;
            let mut elapsed = 0;
            // SAFETY: the active GL context supports timer queries. No nested
            // GL_TIME_ELAPSED queries are used by the renderer.
            unsafe {
                glFinish();
                glGenQueries(1, &mut query);
                assert_ne!(query, 0);
                glBeginQuery(0x88bf, query);
            }
            let cpu = thread_us();
            let started = Instant::now();
            let first = 9 + batch as u64 * FRAMES;
            for i in first..first + FRAMES {
                render(mode, i)?;
            }
            // SAFETY: one query was opened above. Synchronization and readback
            // happen only in this qualification fixture at the end of a batch.
            unsafe {
                glEndQuery(0x88bf);
                glGetQueryObjectui64v(query, 0x8866, &mut elapsed);
                glDeleteQueries(1, &query);
                glFinish();
                assert_eq!(glGetError(), 0);
            }
            assert!(elapsed > 0);
            wall_us[mode][batch] = (started.elapsed().as_micros() / FRAMES as u128) as u64;
            cpu_us[mode][batch] = (thread_us() - cpu) / FRAMES as i64;
            gl_ns[mode][batch] = elapsed / FRAMES;
        }
    }
    let traffic = Factories::<VideoDraw>::take_draw_traffic();
    let memory = resident_children();
    let median = BATCHES / 2;
    if N == 2 {
        let mut delta =
            std::array::from_fn::<_, BATCHES, _>(|i| wall_us[1][i] as i64 - wall_us[0][i] as i64);
        delta.sort_unstable();
        eprintln!(
            "paired wall differences (isolated - trusted) us/frame={delta:?}, median={}",
            delta[median]
        );
    }
    for (mode, label) in labels.iter().enumerate() {
        let (mut wall_us, mut cpu_us, mut gl_ns) = (wall_us[mode], cpu_us[mode], gl_ns[mode]);
        wall_us.sort_unstable();
        cpu_us.sort_unstable();
        gl_ns.sort_unstable();
        eprintln!(
            "{label}: {BATCHES} x {FRAMES} frames {}x{} -> {WIDTH}x{HEIGHT}, sorted batch means wall (us) {wall_us:?}, presenter CPU (us) {cpu_us:?}, GL elapsed (ns) {gl_ns:?}",
            MODE.width, MODE.height
        );
        eprintln!(
            "{label}: median wall={}us, presenter CPU={}us, GL elapsed={}ns/frame",
            wall_us[median], cpu_us[median], gl_ns[median]
        );
    }
    eprintln!(
        "total (requests, tx bytes, rx bytes)={traffic:?}, fixture descendant RSS (KiB)={memory:?}"
    );
    Ok(traffic)
}

fn baseline(
    canvas: &mut Canvas<Window>,
    frame: &Frame,
    mut legacy: Option<GlDrawing>,
) -> Result<()> {
    let creator = canvas.texture_creator();
    let mut texture =
        creator.create_texture_streaming(PixelFormatEnum::IYUV, MODE.width, MODE.height)?;
    let label = if legacy.is_some() {
        "isolated legacy effect"
    } else {
        "SDL no effect"
    };
    let (calls, tx, rx) = measure([label], |_, id| {
        texture.update(None, &frame.0, MODE.width as usize)?;
        canvas.clear();
        canvas.copy(&texture, None, None)?;
        if let Some(draw) = &mut legacy {
            assert!(draw.draw(&frame.1, id, 0));
            assert_eq!(draw.plugins.draws.running().count(), 1);
        }
        canvas.present();
        Ok(())
    })?;
    if legacy.is_some() {
        let bytes = calls * WIDTH as usize * HEIGHT as usize * 4;
        assert_eq!(calls, BATCHES * FRAMES as usize);
        assert!(tx >= bytes && rx >= bytes);
    } else {
        assert_eq!((calls, tx, rx), (0, 0, 0));
    }
    Ok(())
}

fn picture(
    canvas: &mut Canvas<Window>,
    root: &Path,
    frame: &Frame,
    values: (bool, u32, u32),
    sandbox: bool,
) -> Result<Vec<u8>> {
    let (sharp, deband, dither) = values;
    Factories::<VideoDraw>::set_plan(root, sharp, deband, dither)?;
    Factories::<VideoDraw>::take_draw_traffic();
    let (factories, lease) = Factories::<VideoDraw>::plan_fixture(root, sandbox)?;
    let mut drawing =
        GlDrawing::open(canvas, factories, Factories::default(), MODE, Profile::H264)?
            .ok_or("plan declined by GL")?;
    let (index, plan) = drawing
        .plugins
        .draws
        .effect_plan()
        .ok_or("plan was not active")?;
    assert_eq!(index, 0);
    assert_eq!(
        (plan.scale, plan.deband, plan.dither),
        (sharp.into(), deband, dither)
    );
    let traffic = Factories::<VideoDraw>::take_draw_traffic();
    assert_eq!(traffic.0 > 0, sandbox);
    assert!(traffic.1 < 4096 && traffic.2 < 4096);
    eprintln!("sandbox={sandbox}, {plan:?}, setup traffic={traffic:?}");
    drawing.reset();
    assert_eq!(drawing.plugins.draws.effect_plan(), Some((0, plan)));
    assert!(drawing.effect(frame));
    assert!(drawing.draw(&frame.1, 1, 0));
    let pixels = canvas.read_pixels(None, PixelFormatEnum::RGB24)?;
    assert_eq!(pixels.len(), (WIDTH * HEIGHT * 3) as usize);
    canvas.present();
    assert_eq!(Factories::<VideoDraw>::take_draw_traffic(), (0, 0, 0));
    if values == (false, 0, 0) {
        let live = drawing.plugins.draws[index]
            .module()
            .live
            .clone()
            .ok_or("no live effect plan settings")?;
        let data = tempfile::tempdir()?;
        let paths = Paths {
            private_data: Some(data.path().into()),
            bundled_plugins: Some(root.into()),
        };
        let control = live.clone();
        std::thread::spawn(move || -> Result<()> {
            use std::sync::{Arc, atomic::AtomicBool};
            let open = || Manager::new("effect-test", "1.0.0", paths.clone());
            let manager = open()?;
            let request = [LiveRequest {
                contract: "video-draw/1".into(),
                key: "deband".into(),
            }]
            .into_iter()
            .collect();
            let field = control
                .fields(&manager, &request)?
                .pop()
                .ok_or("missing deband setting")?;
            let eight = serde_json::json!(8);
            assert_eq!(field.value, 0);
            assert!(
                control
                    .apply("deband", &serde_json::json!(17), Arc::default())
                    .is_err()
            );
            assert!(
                control
                    .apply("enabled", &serde_json::json!(false), Arc::default())
                    .is_err()
            );
            assert!(
                control
                    .apply("deband", &eight, Arc::new(AtomicBool::new(true)))
                    .is_err()
            );
            assert!(
                control
                    .save(&manager, &field, &eight, Arc::default(), || false)
                    .is_err()
            );
            assert_eq!(
                control.save(&manager, &field, &eight, Arc::default(), || true)?,
                sandbox
            );
            drop(manager);
            let reopened = open()?;
            let saved = control
                .fields(&reopened, &request)?
                .pop()
                .ok_or("lost deband setting")?;
            assert_eq!(saved.value, eight);
            assert_ne!(saved.revision, field.revision);
            assert!(
                control
                    .save(&reopened, &field, &eight, Arc::default(), || true)
                    .is_err()
            );
            let traffic = Factories::<VideoDraw>::take_draw_traffic();
            assert_eq!(traffic.0 == 1, sandbox);
            eprintln!(
                "live deband 0 -> 8 persisted, stale revision rejected, control traffic={traffic:?}"
            );
            Ok(())
        })
        .join()
        .expect("control thread panicked")?;
        assert!(drawing.effect(frame));
        assert!(drawing.draw(&frame.1, 2, 0));
        let changed = canvas.read_pixels(None, PixelFormatEnum::RGB24)?;
        canvas.present();
        assert_eq!(drawing.plugins.draws.effect_plan().unwrap().1.deband, 8);
        let difference = changed
            .as_chunks::<3>()
            .0
            .iter()
            .zip(pixels.as_chunks::<3>().0.iter())
            .filter(|(a, b)| a != b)
            .count();
        assert!(difference > 0);
        assert_eq!(Factories::<VideoDraw>::take_draw_traffic(), (0, 0, 0));
        eprintln!(
            "sandbox={sandbox} live deband changed {difference} pixels without any presenter RPC"
        );
    }
    lease.revoke();
    assert!(drawing.plugins.draws.effect_plan().is_none());
    assert!(!drawing.effect(frame));
    let revoked = drawing.plugins.draws[index].module().live.as_ref().unwrap();
    assert!(!revoked.editable());
    assert!(
        revoked
            .apply("deband", &6.into(), Default::default())
            .is_err()
    );
    assert_eq!(Factories::<VideoDraw>::take_draw_traffic(), (0, 0, 0));
    Ok(pixels)
}

fn paired(canvas: &mut Canvas<Window>, root: &Path, frame: &Frame) -> Result<()> {
    Factories::<VideoDraw>::set_plan(root, true, 8, 2)?;
    let mut pair = Vec::new();
    for isolated in [false, true] {
        let (factories, _) = Factories::<VideoDraw>::plan_fixture(root, isolated)?;
        let drawing =
            GlDrawing::open(canvas, factories, Factories::default(), MODE, Profile::H264)?
                .ok_or("missing presenter")?;
        let plan = drawing.plugins.draws.effect_plan().ok_or("missing plan")?.1;
        assert_eq!((plan.scale, plan.deband, plan.dither), (1, 8, 2));
        pair.push(drawing);
    }
    let traffic = measure(["trusted plan", "isolated plan"], |mode, id| {
        let drawing = &mut pair[mode];
        assert!(drawing.effect(frame));
        assert!(drawing.draw(&frame.1, id, 0));
        canvas.present();
        Ok(())
    })?;
    assert_eq!(traffic, (0, 0, 0));
    Ok(())
}

fn cooperative(
    canvas: &mut Canvas<Window>,
    frame: &Frame,
    combined: &[u8],
    finishing: &[u8],
    scaling: &[u8],
) -> Result<()> {
    use std::fs;
    const SCALE: &str = "core.video-draw.upscale";
    const FINISH: &str = "core.video-draw.plan";
    let stack = tempfile::tempdir()?;
    let root = stack.path();
    Factories::<VideoDraw>::draw_stack(root)?;
    for first in [SCALE, FINISH] {
        if first == FINISH {
            // Supply a local optional dependency to change initialization
            // order. There is no exported API or shared context.
            let source = "https://github.com/Nonary/Streaming-SDK/blob/main/client/examples/draw/cooperate/video-draw.upscale.json";
            for name in ["upscale", "plan"] {
                let file = root.join(format!("video-draw.{name}.json"));
                let mut binding: serde_json::Value = serde_json::from_slice(&fs::read(&file)?)?;
                if name == "upscale" {
                    binding["source"] = source.into();
                } else {
                    binding["optionalDependencies"] = serde_json::json!({source:"^1"});
                }
                fs::write(file, serde_json::to_vec(&binding)?)?;
            }
        }
        for sandbox in [false, true] {
            let (factories, leases) = Factories::<VideoDraw>::plan_group(root, sandbox)?;
            let mut drawing =
                GlDrawing::open(canvas, factories, Factories::default(), MODE, Profile::H264)?
                    .ok_or("missing cooperative drawing stage")?;
            assert_eq!(drawing.plugins.draws.running().count(), 2);
            let (index, plan) = drawing.plugins.draws.effect_plan().unwrap();
            assert_eq!(drawing.plugins.draws[index].module().id, first);
            assert_eq!((plan.scale, plan.deband, plan.dither), (1, 8, 2));
            Factories::<VideoDraw>::take_draw_traffic();
            drawing.plugins.start_benchmark();
            for (id, expected) in [(1, combined), (2, finishing)] {
                if id == 2 {
                    leases[SCALE].revoke();
                }
                assert!(drawing.effect(frame));
                assert!(drawing.draw(&frame.1, id, 0));
                assert!(
                    canvas.read_pixels(None, PixelFormatEnum::RGB24)? == expected,
                    "cooperative plan differed at frame {id}, sandbox={sandbox}, first={first}"
                );
                canvas.present();
            }
            leases[FINISH].revoke();
            assert!(!drawing.effect(frame));
            assert_eq!(drawing.plugins.measured_plans(), (2, 1, 2, 2));
            let counts = drawing.plugins.benchmark.as_ref().unwrap();
            assert!(counts.bindings.values().all(|c| c.effects == 0));
            assert_eq!(Factories::<VideoDraw>::take_draw_traffic(), (0, 0, 0));
            eprintln!(
                "sandbox={sandbox}, first={first}: combined and surviving pixels matched their single-provider references without IPC"
            );
        }
    }
    // Each package works on its own too, including when its declared
    // optional dependency has no binding or library on this installation.
    for (only, expected) in [("plan", finishing), ("upscale", scaling)] {
        let single = tempfile::tempdir()?;
        for file in [
            format!("video-draw.{only}.json"),
            format!("core.video-draw.{only}.so"),
        ] {
            fs::copy(root.join(&file), single.path().join(file))?;
        }
        for sandbox in [false, true] {
            let (factory, _) = Factories::<VideoDraw>::plan_fixture(single.path(), sandbox)?;
            let mut drawing =
                GlDrawing::open(canvas, factory, Factories::default(), MODE, Profile::H264)?
                    .ok_or("missing independent plan")?;
            assert_eq!(drawing.plugins.draws.running().count(), 1);
            assert!(drawing.effect(frame));
            assert!(drawing.draw(&frame.1, 1, 0));
            assert!(
                canvas.read_pixels(None, PixelFormatEnum::RGB24)? == expected,
                "standalone pixels differed for {only}, sandbox={sandbox}"
            );
            canvas.present();
            eprintln!(
                "sandbox={sandbox}, {only} alone matched its reference with peer files absent"
            );
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires Linux SDK User isolation and a dedicated desktop GL thread"]
fn isolated_effect_plans() -> Result<()> {
    let root = tempfile::tempdir()?;
    Factories::<VideoDraw>::draw_package(root.path(), "plan")?;
    let (_sdl, mut canvas) = video()?;
    let frame = frame();
    baseline(&mut canvas, &frame, None)?;
    paired(&mut canvas, root.path(), &frame)?;
    let mut images = vec![];
    for values in [
        (false, 0, 0),
        (true, 0, 0),
        (false, 8, 0),
        (false, 0, 2),
        (true, 8, 2),
    ] {
        let native = picture(&mut canvas, root.path(), &frame, values, false)?;
        let worker = picture(&mut canvas, root.path(), &frame, values, true)?;
        assert!(
            native == worker,
            "isolated and trusted pixels differ for {values:?}"
        );
        images.push(worker);
    }
    let sample = |index: usize, x: usize, y: usize| images[index][(y * WIDTH as usize + x) * 3];
    let edge = |i| {
        [
            sample(i, 638, 8),
            sample(i, 639, 8),
            sample(i, 640, 8),
            sample(i, 641, 8),
        ]
    };
    eprintln!(
        "upscaled hard edge linear={:?}, sharp={:?}, deband={:?}",
        edge(0),
        edge(1),
        edge(2)
    );
    // At 2x the two adjacent output centres interpolate the input edge
    // at 1/4 and 3/4. Check all channels, not just a change versus sharp.
    let expected = [60, 93, 158, 191];
    let (rows, tail) = images[0].as_chunks::<{ WIDTH as usize * 3 }>();
    assert!(tail.is_empty());
    assert_eq!(rows.len(), HEIGHT as usize);
    for row in rows {
        for (x, code) in expected.into_iter().enumerate() {
            let i = (638 + x) * 3;
            assert_eq!(row[i..i + 3], [code; 3], "STREAMING_SCALE_LINEAR x={x}");
        }
    }
    eprintln!(
        "STREAMING_SCALE_LINEAR RGB8 {expected:?} across {HEIGHT} rows, trusted and SDK User"
    );
    assert!(edge(1)[1] < edge(0)[1] && edge(1)[2] > edge(0)[2]);
    assert_eq!(edge(0), edge(2), "deband must preserve hard edges");
    assert!(sample(2, 29, 8) > sample(0, 29, 8));
    assert!(sample(2, 34, 8) < sample(0, 34, 8));
    let mut pattern = Vec::new();
    for y in 0..4 {
        for x in 0..4 {
            let v = sample(3, 800 + x, y);
            assert_eq!(v, sample(3, 804 + x, y + 4));
            assert!(v.abs_diff(191) <= 1);
            pattern.push(v);
        }
    }
    assert!(pattern.contains(&190) && pattern.contains(&192));
    assert_eq!(
        pattern.iter().map(|x| usize::from(*x)).sum::<usize>(),
        191 * 16
    );
    eprintln!("4x4 dither at flat 191={pattern:?}");
    for i in 1..5 {
        let changed = images[0]
            .as_chunks::<3>()
            .0
            .iter()
            .zip(images[i].as_chunks::<3>().0.iter())
            .filter(|(a, b)| a != b)
            .count();
        assert!(changed > 0 && changed < (WIDTH * HEIGHT) as usize);
        eprintln!(
            "{} changed RGB pixels vs linear={changed} / {}",
            ["linear", "sharp", "deband", "dither", "combined"][i],
            WIDTH * HEIGHT
        );
    }
    let finishing = picture(&mut canvas, root.path(), &frame, (false, 8, 2), false)?;
    let scaling = picture(&mut canvas, root.path(), &frame, (true, 4, 0), false)?;
    cooperative(&mut canvas, &frame, &images[4], &finishing, &scaling)
}

#[test]
#[ignore = "requires Linux SDK User isolation and a dedicated desktop GL thread"]
fn isolated_effect_plan_colour_and_failure() -> Result<()> {
    let root = tempfile::tempdir()?;
    Factories::<VideoDraw>::draw_stack(root.path())?;
    let (_sdl, mut canvas) = video()?;
    let (factory, _) = Factories::<VideoDraw>::plan_group(root.path(), true)?;
    let mut drawing = GlDrawing::open(&canvas, factory, Factories::default(), MODE, Profile::H264)?
        .ok_or("missing presenter")?;
    assert_eq!(drawing.plugins.draws.running().count(), 2);

    // BT.709 limited-range patches in the top-left, top-right, bottom-left
    // and bottom-right. Unlike a grayscale ramp this detects flipped rows,
    // full/limited range mistakes, and interchanged chroma planes.
    let mut frame = frame();
    frame.1.tags[2] = 1;
    let (y, chroma) = frame.0.split_at_mut(MODE.pixels());
    let (u, v) = chroma.split_at_mut(MODE.pixels() / 4);
    let patches = [
        [16, 128, 128],
        [235, 128, 128],
        [63, 102, 240],
        [32, 240, 118],
    ];
    for (plane, values) in [y, u, v].into_iter().enumerate() {
        let width = MODE.width as usize / if plane == 0 { 1 } else { 2 };
        let half = values.len() / 2;
        for (i, value) in values.iter_mut().enumerate() {
            let patch = 2 * (i / half) + (i % width) / (width / 2);
            *value = patches[patch][plane];
        }
    }
    assert!(drawing.effect(&frame));
    assert!(drawing.draw(&frame.1, 1, 0));
    let pixels = canvas.read_pixels(None, PixelFormatEnum::RGB24)?;
    canvas.present();
    for (x, y, rgb) in [
        (100, 100, [0, 0, 0]),
        (900, 100, [255, 255, 255]),
        (100, 500, [255, 0, 0]),
        (900, 500, [0, 0, 255]),
    ] {
        let at = 3 * (y * WIDTH as usize + x);
        let actual = &pixels[at..at + 3];
        assert!(
            actual.iter().zip(rgb).all(|(a, b)| a.abs_diff(b) <= 2),
            "RGB at ({x}, {y}) {actual:?}, expected {rgb:?}"
        );
    }

    // No read past the last plane, no stale plan on a later frame. The
    // false return selects the regular SDL picture upload in the viewer.
    let last = frame.0.pop().unwrap();
    assert!(!drawing.effect(&frame));
    assert!(drawing.plugins.is_empty());
    frame.0.push(last);
    assert!(!drawing.effect(&frame));
    Ok(())
}

#[test]
#[ignore = "requires Linux SDK User isolation and a dedicated desktop GL thread"]
fn isolated_effect_plan_does_not_open_an_unused_source() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (_sdl, canvas) = video()?;
    for name in ["plan", "zoom", "pattern"] {
        Factories::<VideoDraw>::draw_package(root.path(), name)?;
    }
    // The source has passed preflight. Neither the exclusive plan nor the
    // coexisting viewport has an image callback that could consume it.
    let drawing = GlDrawing::open(
        &canvas,
        Factories::<VideoDraw>::isolated_fixture(Slot::VideoDraw, root.path())?,
        Factories::<VideoSource>::isolated_fixture(Slot::VideoSource, root.path())?,
        MODE,
        Profile::H264,
    )?
    .ok_or("missing draw stage")?;
    assert_eq!(drawing.plugins.draws.running().count(), 2);
    assert!(drawing.plugins.draws.effect_plan().is_some());
    assert_eq!(drawing.plugins.sources.running().count(), 0);
    Ok(())
}

#[test]
#[ignore = "requires Linux SDK User isolation, the software GL worker and a dedicated GL thread"]
fn isolated_legacy_draw_cost() -> Result<()> {
    let root = tempfile::tempdir()?;
    Factories::<VideoDraw>::draw_package(root.path(), "warm")?;
    let (_sdl, mut canvas) = video()?;
    let legacy = GlDrawing::open(
        &canvas,
        Factories::<VideoDraw>::isolated_fixture(Slot::VideoDraw, root.path())?,
        Factories::default(),
        MODE,
        Profile::H264,
    )?
    .ok_or("legacy effect declined")?;
    baseline(&mut canvas, &frame(), Some(legacy))
}
