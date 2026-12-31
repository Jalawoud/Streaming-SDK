//! Public C contracts exercised on the same native image in both modes.
//! Run alone with --test-threads=1 and SDL_VIDEODRIVER=dummy on Linux.
//! The windowless renderer also works without SDL in the provider worker.
use super::super::*;
use std::{
    fs,
    process::Command,
    time::{Duration, Instant},
};
mod delivery;

const MODE: Mode = Mode {
    width: 256,
    height: 256,
    fps: 60,
};

fn fixture(root: &Path, slot: Slot, name: &str, source: &str) -> Result<()> {
    let role = slot.interface();
    let id = format!("core.{role}.{name}");
    let mut manifest = serde_json::json!({"id":id, "contract":format!("{role}/1"), "name":name});
    if name == "delivery" {
        manifest["claims"] = serde_json::json!(["input.keys", "input.mouse"]);
    }
    if slot == Slot::VideoRepair {
        manifest["settings"] = serde_json::json!([{
            "key":"enabled", "kind":"boolean", "label":"Enabled", "default":true
        }]);
    }
    fs::write(
        root.join(format!("{role}.json")),
        serde_json::to_vec(&manifest)?,
    )?;
    let mut build = Command::new(
        std::env::var_os("CC").unwrap_or_else(|| if cfg!(windows) { "gcc" } else { "cc" }.into()),
    );
    let ext = if cfg!(windows) { "dll" } else { "so" };
    build
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "-std=c11",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-shared",
            "-I../client/include",
        ])
        .arg(if source == "pixels" {
            "../client/examples/render/pixels.c".to_owned()
        } else {
            format!("native/tests/{source}.c")
        });
    if cfg!(windows) {
        build.arg("-static-libgcc");
    } else {
        build.arg("-fPIC");
    }
    if name == "idle" {
        build.arg("-DIDLE");
    }
    if name == "vk" {
        build.arg("-DTEST_VULKAN");
    }
    if name == "planar" {
        build.arg("-DSTREAMING_EXPECT_OUTPUT_TIME=999");
    }
    if source == "isolated_callbacks" {
        build.arg("-DSTREAMING_FAILURE_FIXTURE");
    }
    if slot == Slot::Session {
        build.arg("-DSTREAMING_INGRESS_FIXTURE");
    }
    if name == "focused" {
        build.arg("-DSTREAMING_MAPPER_FIXTURE");
    }
    if name == "report" {
        build.arg("-DSTREAMING_REPORT_PCM");
    }
    if name == "periodf" {
        build.arg("-DFLOAT_OUTPUT");
    }
    if name == "planar" || source == "isolated_period" {
        let flags = Command::new("pkg-config")
            .args(["--cflags", "--libs", "sdl2"])
            .output()?;
        assert!(flags.status.success());
        build
            .arg("-DSTREAMING_FIXTURE_SDL")
            .args(std::str::from_utf8(&flags.stdout)?.split_whitespace());
    }
    assert!(
        build
            .arg("-o")
            .arg(root.join(format!("{id}.{ext}")))
            .status()?
            .success()
    );
    Ok(())
}

fn factory<T>(root: &Path, slot: Slot, sandbox: bool) -> Result<Factory<T>> {
    let selection = slot.fixture(root)?;
    let authorize: abi::Authorize = if sandbox { isolated } else { dispatch };
    // SAFETY: trusted mode loads this test's own freshly compiled fixture.
    // Worker mode returns only the trusted host callback table.
    let factory = unsafe { abi::Factory::prepare_with(slot, selection, Some(authorize))? };
    assert_eq!(super::image_digest(factory.module()).is_some(), sandbox);
    Ok(Factory(factory, PhantomData))
}

// SDL's disk driver records the *trusted output*, after the broker's period
// requests and sample conversion. Run in a child with a private environment
// so this never reconfigures or writes to the user's default playback device.
#[test]
#[ignore = "requires real SDK User workers, SDL disk audio and a C compiler"]
fn isolated_audio_period() -> Result<()> {
    const PROBE: &str = "STREAMING_TEST_AUDIO_PERIOD";
    if let Some(name) = std::env::var_os(PROBE) {
        let name = name.to_str().unwrap();
        assert!(matches!(name, "period" | "periodf"));
        assert_eq!(std::env::var("SDL_AUDIODRIVER")?, "disk");
        // SAFETY: this test-only process has no active driver. Check the
        // effective selection before requesting a device from either path.
        unsafe {
            assert_eq!(sdl2::sys::SDL_AudioInit(ptr::null()), 0);
            let driver = sdl2::sys::SDL_GetCurrentAudioDriver();
            assert!(!driver.is_null() && CStr::from_ptr(driver) == c"disk");
            sdl2::sys::SDL_AudioQuit();
        }
        let sandbox = std::env::var_os("STREAMING_TEST_AUDIO_ISOLATED").is_some();
        let root = std::env::current_dir()?;
        let factory = factory::<Audio>(&root, Slot::Audio, sandbox)?;
        let format = crate::local_audio::Format {
            channels: 2,
            rate: 48000,
            speaker_mask: 3,
        };
        let mut output = crate::local_audio::open_output(Some(factory), format, || {
            Err("unexpected audio fallback".into())
        })?;
        for phase in [1, 2] {
            if phase == 2 {
                output.clear();
            }
            assert!(output.submit(&[phase, -phase])?);
            let end = Instant::now() + Duration::from_secs(3);
            while !output.submit(&[0, 0])? {
                assert!(Instant::now() < end, "audio callback timeout");
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        drop(output);
        return Ok(());
    }
    for name in ["period", "periodf"] {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        fixture(&root, Slot::Audio, name, "isolated_period")?;
        // SDL2-compat can drain multiple fixed 256-frame plugin callbacks at
        // once. The disk recording must contain contiguous PCM in both modes.
        for (device_frames, sandbox) in [256, 480, 512, 1024]
            .into_iter()
            .flat_map(|n| [(n, false), (n, true)])
        {
            let filename = format!("period-{device_frames}-{sandbox}.raw");
            let mut command = Command::new(std::env::current_exe()?);
            command
                .current_dir(&root)
                .args([
                    "isolated_audio_period",
                    "--ignored",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env("SDL_AUDIODRIVER", "disk")
                .env("SDL_AUDIO_DRIVER", "disk")
                .env("SDL_AUDIO_DEVICE_SAMPLE_FRAMES", device_frames.to_string())
                .env("SDL_DISKAUDIOFILE", &filename)
                .env("SDL_AUDIO_DISK_OUTPUT_FILE", &filename)
                .env_remove("STREAMING_TEST_AUDIO_ISOLATED")
                .env(PROBE, name);
            if sandbox {
                command.env("STREAMING_TEST_AUDIO_ISOLATED", "1");
            }
            assert!(command.status()?.success());
            let recording = fs::read(root.join(filename))?;
            let mut next = 0;
            for phase in [1, 2] {
                let mut period = Vec::new();
                for i in 0..256i16 {
                    if name == "period" {
                        let left: i16 = if phase == 1 { 1111 } else { -2222 };
                        period.extend(left.to_le_bytes());
                        period.extend((i * 17 - 2000).to_le_bytes());
                    } else if sandbox {
                        let left: i16 = if phase == 1 { 4096 } else { -8192 };
                        let right = if i % 2 == 0 { i16::MIN } else { i16::MAX };
                        period.extend(left.to_le_bytes());
                        period.extend(right.to_le_bytes());
                    } else {
                        let left: f32 = if phase == 1 { 0.125 } else { -0.25 };
                        let right: f32 = if i % 2 == 0 { -1.5 } else { 1.25 };
                        period.extend(left.to_le_bytes());
                        period.extend(right.to_le_bytes());
                    }
                }
                let samples = period.repeat(3);
                let offset = recording[next..]
                    .windows(samples.len())
                    .position(|part| part == samples)
                    .unwrap_or_else(|| {
                        panic!(
                            "{name}, isolated={sandbox}, device={device_frames}, phase={phase}, {} recorded bytes",
                            recording.len()
                        )
                    });
                next += offset + samples.len();
            }
            eprintln!(
                "{name}, isolated={sandbox}, device={device_frames}, SDL disk confirmed two distinct sets of 3 stereo periods of 256 frames across reset"
            );
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires real SDK User workers and a C compiler"]
fn isolated_call_costs() -> Result<()> {
    fn check(sandbox: bool, name: &str, mut run: impl FnMut(u32) -> Result<()>) -> Result<()> {
        let mut timings = Vec::with_capacity(400);
        Factories::<VideoDraw>::take_draw_traffic();
        for n in 1..=400 {
            let start = Instant::now();
            run(n)?;
            timings.push(start.elapsed().as_nanos());
        }
        let (calls, tx, rx) = Factories::<VideoDraw>::take_draw_traffic();
        timings.sort_unstable();
        assert_eq!(calls, if sandbox { 400 } else { 0 });
        eprintln!(
            "{name} sandbox={sandbox} p50={}ns p95={}ns calls={calls}/400 request={} B reply={} B",
            timings[200],
            timings[380],
            tx / 400,
            rx / 400
        );
        Ok(())
    }
    let format = crate::local_audio::Format {
        channels: 2,
        rate: 48000,
        speaker_mask: 3,
    };
    for name in ["report", "view"] {
        let tmp = tempfile::tempdir()?;
        fixture(tmp.path(), Slot::Audio, name, "isolated_reports")?;
        for sandbox in [false, true] {
            let factory = factory::<Audio>(tmp.path(), Slot::Audio, sandbox)?;
            let mut output = crate::local_audio::open_output(Some(factory), format, || {
                Err("unexpected fallback".into())
            })?;
            assert!(!output.submit(&[0; 480])?);
            check(sandbox, name, |n| {
                assert!(output.submit(&[17; 480])?);
                let report = output.report().unwrap();
                assert_eq!(report.clock.position, u64::from(n) * 240);
                assert_eq!(report.metrics.sequence, n);
                assert_eq!(report.feedback.low, if n % 5 == 0 { 0 } else { n as u16 });
                Ok(())
            })?;
            output.clear();
            assert!(output.submit(&[21; 480])?);
            assert_eq!(output.report().unwrap().clock.position, 240);
            // A callback can update the clock between the broker's request
            // and the response. Keep it, but reject future time independently
            // of the valid metrics in the same response.
            assert!(output.submit(&[23; 480])?);
            let current = output.report().unwrap();
            assert_eq!(current.clock.position, 480);
            assert_ne!(current.clock.time_us, 0);
            assert!(output.submit(&[24; 480])?);
            let future = output.report().unwrap();
            assert_eq!(future.clock.position, 0);
            assert_eq!(future.metrics.sequence, 3);
            if sandbox {
                // No follow-up RPC or delivery after the channel is retired,
                // even for an already acknowledged audio block.
                assert!(output.submit(&[22; 480])?);
                Factories::<VideoDraw>::take_draw_traffic();
                authority::rotate();
                let stale = output.report().unwrap();
                assert_eq!(stale.clock.position, 0);
                assert_eq!(stale.metrics.sequence, 0);
                assert_eq!(stale.feedback.low, 0);
                assert_eq!(Factories::<VideoDraw>::take_draw_traffic().0, 0);
            }
        }
    }
    let tmp = tempfile::tempdir()?;
    fixture(tmp.path(), Slot::Desktop, "poll", "isolated_reports")?;
    for sandbox in [false, true] {
        let mut mapper = factory::<Desktop>(tmp.path(), Slot::Desktop, sandbox)?.desktop()?;
        check(sandbox, "poll", |n| {
            crate::desktop::provider::FocusedEvent::check_poll(&mut mapper, n);
            Ok(())
        })?;
    }
    Ok(())
}

fn hooks_test(root: &Path, sandbox: bool) -> Result<()> {
    let mut stream = factory::<Stream>(root, Slot::SessionHooks, sandbox)?
        .open(video_open(MODE, Profile::H264))?;
    assert!(stream.can_prepare());
    assert_eq!(stream.prepare(b"deny"), 0);
    assert_eq!(stream.prepare(b"review"), 1);
    stream.connected(br#"{"app":5}"#);
    for outcome in 0..4 {
        stream.dispatch(hooks::Event::Block([
            5 + outcome,
            0,
            1,
            19,
            2,
            18,
            1,
            outcome,
        ]));
    }
    for (frame, bytes) in [(4, vec![]), (5, b"x\0z".to_vec())] {
        stream.dispatch(hooks::Event::Arrival(
            hooks::Arrival {
                frame,
                rtp: 10,
                bytes: 3,
                idr: 1,
                rtt_ms: 2,
                variance_ms: 7,
                first_us: 15,
                assembled_us: 16,
            },
            bytes,
        ));
    }
    stream.dispatch(hooks::Event::Decoded(hooks::Decoded {
        frame: 5,
        rtp: 10,
        submitted_us: 20,
        output_us: 12345,
    }));
    for kind in 0..5 {
        let sample = if kind == 0 {
            hooks::Presentation {
                frame: 5,
                rtp: 10,
                accepted: 1,
                ..Default::default()
            }
        } else {
            hooks::Presentation {
                observed_us: 98762 + u64::from(kind) + 90,
                present_refresh: 31,
                sync_refresh: 33,
                ..Default::default()
            }
        };
        stream.dispatch(hooks::Event::Presentation(hooks::Presentation {
            id: 4294967303,
            kind,
            time_us: 98762 + u64::from(kind),
            ..sample
        }));
    }
    stream.dispatch(hooks::Event::Clock(hooks::Clock {
        rate: 48000,
        position: 65,
        ..Default::default()
    }));
    stream.counters(|| hooks::Counters {
        datagrams: 804,
        queue_depth: 3,
        ..Default::default()
    });
    stream.gap(49);
    stream.dispatch(hooks::Event::Message(601, b"a\0b".to_vec()));
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let mut buf = vec![0; 512];
    for stage in 0..=4 {
        stream.poll(
            123,
            &mut buf,
            &tx,
            |id, n| id == 601 && n == 4,
            |call| {
                assert_eq!(call, b"call");
                Ok(b"yes".to_vec())
            },
            |tag, call| {
                assert_eq!((tag, call), (12, b"menu".as_slice()));
                Ok(Some(b"here".to_vec()))
            },
        );
        if stage == 0 || stage == 4 {
            let sent = rx.try_recv()?;
            assert_eq!((sent.tag, sent.kind), (10 + stage, 601));
            assert_eq!(sent.body, if stage == 0 { b"go\0!" } else { b"done" });
            stream.dispatch(hooks::Event::Sent(sent.tag, true));
        } else {
            assert!(rx.try_recv().is_err());
        }
    }
    eprintln!(
        "sandbox={sandbox} hook returned after all 4 block outcomes and 5 presentation kinds"
    );
    eprintln!(
        "sandbox={sandbox} hook confirmed arrivals 4 metadata-only and 5 with bytes, RTP 10 timestamps 15/16, decoded 20/12345, gap 49 and submission 4294967303 matched ordered feedback"
    );
    Ok(())
}

fn audio_test(root: &Path, sandbox: bool) -> Result<()> {
    let mut audio = factory::<Audio>(root, Slot::Audio, sandbox)?.open(Open {
        channels: 300,
        rate: 192000,
        ..Default::default()
    })?;
    let block = [5, 0, 8, 0, 13, 0, 21, 255];
    let view = extra::DataView {
        size: size_of::<extra::DataView>() as u32,
        encoding: c"demo/audio".as_ptr(),
        channels: 300,
        rate: 192000,
        speaker_mask: 0,
        frame_bytes: 1200,
        data: block.as_ptr(),
        bytes: block.len(),
        record_bytes: 3600,
        offset: 1200,
        event: 0,
        descriptor: ptr::null(),
        descriptor_bytes: 0,
    };
    assert!(
        audio.clock().is_none()
            && audio.buffer_metrics().is_none()
            && audio.local_feedback().is_none()
    );
    let submit = audio.module().extensions.extra.submit.unwrap();
    // SAFETY: strings and bytes remain live for this bounded submission.
    assert_eq!(unsafe { submit(audio.raw().as_ptr(), &view) }, 0);
    let m = audio.buffer_metrics().unwrap();
    assert_eq!(
        (
            m.sequence,
            m.buffered_us,
            m.target_us,
            m.interval_us,
            m.request_us,
            m.underruns,
            m.refused
        ),
        (7, 300, 501, 201, 135, 3, 5)
    );
    let f = audio.local_feedback().unwrap();
    assert_eq!((f.low, f.high, f.duration_ms), (39, 543, 14));
    assert_eq!(audio.clock().unwrap().position, 2718);
    audio.reset();
    assert!(
        audio.clock().is_none()
            && audio.buffer_metrics().is_none()
            && audio.local_feedback().is_none()
    );
    if sandbox {
        // A cached sample produced in the old session must disappear even
        // before the first request on the new worker.
        assert_eq!(unsafe { submit(audio.raw().as_ptr(), &view) }, 0);
        assert!(audio.buffer_metrics().is_some());
        authority::rotate();
        assert!(audio.buffer_metrics().is_none());
        assert!(audio.clock().is_none() && audio.local_feedback().is_none());
        assert_eq!(unsafe { submit(audio.raw().as_ptr(), &view) }, -1);
    }
    Ok(())
}

fn pcm_test(root: &Path, sandbox: bool) -> Result<()> {
    let format = crate::local_audio::Format {
        channels: 2,
        rate: 48000,
        speaker_mask: 3,
    };
    // Pin the same library through both opens. The sample expected by the
    // second instance reflects the first instance's close callback.
    let factories = [
        factory::<Audio>(root, Slot::Audio, sandbox)?,
        factory::<Audio>(root, Slot::Audio, sandbox)?,
    ];
    for (i, factory) in factories.into_iter().enumerate() {
        let mut sink = factory.audio(format)?;
        let block = [i16::MIN, 23, i as i16, i16::MAX];
        assert!(sink.audio(&block, format)?);
        assert!(!sink.audio(&block, format)?);
        sink.reset();
        assert!(sink.audio(&block, format)?);
    }
    eprintln!("sandbox={sandbox} PCM, backpressure, reset and close/reopen passed");
    Ok(())
}

fn filter_test(root: &Path, sandbox: bool, idle: bool) -> Result<()> {
    let mut layer = factory::<VideoFilter>(root, Slot::VideoFilter, sandbox)?
        .open(video_open(MODE, Profile::H264))?;
    let mut frame = FrameMeta::default();
    let mut pixels = vec![0; Profile::H264.size(MODE)];
    let viewport = layer.viewport()?.unwrap();
    assert_eq!(viewport.source, [0.25, 0., 0.75, 1.]);
    layer.submitted(true, true);
    layer.filter(&mut pixels, &frame)?;
    assert_eq!(pixels[0], 13);
    if idle {
        assert!(layer.redraw(1234)? && !layer.redraw(1235)?);
        return Ok(());
    }
    let mut offsets = [0; 4];
    assert_eq!(layer.schedule(&frame, 16666, &mut offsets)?, 2);
    assert_eq!(offsets[..2], [1200, 7600]);
    for (id, accepted, body) in [(0, true, 4096 + 12), (1, true, 1), (106, false, 0)] {
        frame.tags[0] = id;
        Factories::<VideoDraw>::take_draw_traffic();
        assert_eq!(layer.generate(&mut pixels, &frame, 900, 1)?, accepted);
        let (_, _, rx) = Factories::<VideoDraw>::take_draw_traffic();
        assert_eq!(rx, if sandbox { body + 9 } else { 0 });
        assert_eq!(pixels.last(), Some(&73));
        if sandbox {
            assert_eq!(pixels[0], 13); // refused writes never reach the host
        }
    }
    eprintln!("sandbox={sandbox} generated sparse, duplicate and declined frames passed");
    frame.tags[0] = 99;
    assert!(layer.schedule(&frame, 16666, &mut offsets).is_err());
    eprintln!(
        "sandbox={sandbox} viewport crop, transformed luma and scheduled candidate 73 at +7600 us passed, invalid schedule refused"
    );
    let mut expected = pixels.clone();
    for (id, body) in [
        (101, 0),
        (102, 4096 + 12),
        (103, 4096 + 12),
        (104, pixels.len()),
        (105, 12 + 3 * (8 + 4096)),
    ] {
        frame.tags[0] = id;
        let size = expected.len();
        match id {
            102 => expected[size / 2] ^= 17,
            103 => expected[size - 1] ^= 61,
            104 => expected.fill(42),
            105 => {
                expected[0] ^= 7;
                expected[size / 2] ^= 17;
                expected[size - 1] ^= 61;
            }
            _ => (),
        }
        Factories::<VideoDraw>::take_draw_traffic();
        layer.filter(&mut pixels, &frame)?;
        assert_eq!(pixels, expected);
        let (_, _, rx) = Factories::<VideoDraw>::take_draw_traffic();
        assert_eq!(rx, if sandbox { body + 9 } else { 0 });
    }
    eprintln!("sandbox={sandbox} unchanged, middle, tail and full planar update passed");
    eprintln!(
        "sandbox={sandbox} disjoint planar update passed (12324-byte isolated body for 98304 pixel bytes)"
    );
    frame.tags[0] = 0;
    // Compare steady-state cost and measured transfer volume, excluding startup.
    let mut timings = Vec::with_capacity(200);
    Factories::<VideoDraw>::take_draw_traffic();
    for _ in 0..200 {
        let start = Instant::now();
        layer.filter(&mut pixels, &frame)?;
        timings.push(start.elapsed().as_nanos());
    }
    let (calls, tx, rx) = Factories::<VideoDraw>::take_draw_traffic();
    timings.sort_unstable();
    assert_eq!(calls, if sandbox { 200 } else { 0 });
    eprintln!(
        "planar 256x256, sandbox={sandbox}, n=200, p50={} ns p95={} ns calls={calls} request={} B/frame reply={} B/frame",
        timings[100],
        timings[190],
        tx / 200,
        rx / 200
    );
    Ok(())
}

#[repr(C)]
#[derive(Default)]
struct SourceImage {
    size: u32,
    width: u32,
    height: u32,
    format: u32,
    stride: u32,
    pixels: *const u8,
    view: Context,
    id: u64,
}
fn source_test(root: &Path, sandbox: bool) -> Result<()> {
    const DRAW_PIXELS: u32 = 7;
    let mut provider = factory::<VideoSource>(root, Slot::VideoSource, sandbox)?.open_with_device(
        video_open(MODE, Profile::H264),
        ptr::null_mut(),
        DRAW_PIXELS,
    )?;
    let (ctx, read) = provider.callback();
    let mut backend = None;
    let mut v = SourceImage {
        size: size_of::<SourceImage>() as u32,
        ..Default::default()
    };
    for now in [17, 18, 0, 18, 19] {
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            // SAFETY: exact SourceImageV1 layout. Read pixels before the next call.
            let result = unsafe { read(ctx, now, ptr::from_mut(&mut v).cast()) };
            assert!(result == 0 || result == 1);
            if now == 0 && result == 0 {
                break;
            }
            if result == 1 && v.id as u32 == now as u32 + 42 {
                let opened = (v.id >> 32) as u32;
                // Even on a graphical station an explicit CPU open gets no device.
                assert_eq!(opened, DRAW_PIXELS);
                assert_eq!(*backend.get_or_insert(opened), opened);
                let rgba = now == 18;
                assert_eq!(
                    (v.width, v.height, v.format),
                    (2, 2, if rgba { 1 } else { 2 })
                );
                assert!(v.view.is_null() && !v.pixels.is_null() && v.stride >= 8);
                // SAFETY: the fixture and host adapter each lend two valid rows.
                let row = |i| unsafe {
                    std::slice::from_raw_parts(v.pixels.add(v.stride as usize * i), 8)
                };
                if rgba {
                    assert_eq!(row(0), [33, 22, 11, 255, 66, 55, 44, 255]);
                    assert_eq!(row(1), [99, 88, 77, 255, 53, 42, 31, 255]);
                } else {
                    assert_eq!(row(0), [11, 22, 33, 255, 44, 55, 66, 255]);
                    assert_eq!(row(1), [77, 88, 99, 255, 31, 42, 53, 255]);
                }
                break;
            }
            assert!(Instant::now() < until, "stale or missing source image");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    let backend = backend.expect("a source returned an image");
    eprintln!("sandbox={sandbox} source backend={backend}, padded RGBA8/BGRA8 both rows exact");
    if sandbox {
        let bytes = || {
            provider
                .module()
                .external_owner::<super::Owner>()
                .unwrap()
                ._channel
                .latest_bytes
                .load(std::sync::atomic::Ordering::Acquire)
        };
        let until = Instant::now() + Duration::from_secs(3);
        while bytes() != 8 {
            // SAFETY: same live source and initialized output as above.
            assert_eq!(unsafe { read(ctx, 19, ptr::from_mut(&mut v).cast()) }, 1);
            assert_eq!(v.id, (u64::from(backend) << 32) | 61);
            assert!(Instant::now() < until, "unchanged picture retransmitted");
            std::thread::sleep(Duration::from_millis(2));
        }
        eprintln!("source unchanged, only the 8-byte ID returned");
        authority::rotate();
        // SAFETY: same live callback and output. Its grant is now stale.
        assert_eq!(unsafe { read(ctx, 20, ptr::from_mut(&mut v).cast()) }, -1);
    }
    Ok(())
}

#[test]
#[ignore = "requires a real SDK User worker and a C compiler"]
fn isolated_source_formats() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    fixture(
        tmp.path(),
        Slot::VideoSource,
        "callbacks",
        "isolated_callbacks",
    )?;
    for sandbox in [false, true] {
        source_test(tmp.path(), sandbox)?;
    }
    Ok(())
}

fn recovery(root: &Path) -> Result<()> {
    let open = || {
        factory::<VideoFilter>(root, Slot::VideoFilter, true)?.open(video_open(MODE, Profile::H264))
    };
    let mut frame = FrameMeta::default();
    let mut pixels = vec![0; Profile::H264.size(MODE)];
    let mut old = open()?;
    old.filter(&mut pixels, &frame)?;
    assert_eq!(pixels[0], 10);
    frame.tags[0] = u32::MAX; // private fixture exits in the worker
    assert!(old.filter(&mut pixels, &frame).is_err());
    frame.tags[0] = 0;
    assert!(old.filter(&mut pixels, &frame).is_err());
    assert_eq!(pixels[0], 10);
    authority::rotate();
    let mut fresh = open()?;
    fresh.filter(&mut pixels, &frame)?;
    assert_eq!(pixels[0], 20);
    assert!(old.filter(&mut pixels, &frame).is_err());
    authority::rotate();
    assert!(fresh.filter(&mut pixels, &frame).is_err());
    assert_eq!(pixels[0], 20);
    eprintln!("worker exit, stale activation rejection and fresh independent instance passed");
    Ok(())
}

#[cfg(target_os = "linux")]
fn renderer_test(root: &Path, sandbox: bool) -> Result<()> {
    let sdl = sdl2::init()?;
    let video = sdl.video()?;
    let events = sdl.event_pump()?;
    let window = video.window("fixture", 256, 256).hidden().build()?;
    let selected = Slot::Renderer.fixture(root)?;
    assert!(
        authority::callbacks(Slot::Renderer, &selected.provider)?.allows(
            "video-render",
            1,
            "window"
        )
    );
    let mut renderer = factory::<VideoRenderer>(root, Slot::Renderer, sandbox)?.renderer(
        MODE,
        Profile::H264,
        &window,
        Presentation::default(),
    )?;
    assert!(renderer.wants_decoder_output());
    let mut pixels = vec![128; Profile::H264.size(MODE)];
    pixels[0] = 17;
    renderer.submit(&pixels, &FrameMeta::default(), 999, 1, false)?;
    let surface = window
        .surface(&events)?
        .convert_format(sdl2::pixels::PixelFormatEnum::RGBA32)?;
    surface.with_lock(|bytes| {
        assert_eq!(bytes.len(), 256 * 256 * 4);
        for pixel in bytes.as_chunks::<4>().0 {
            assert_eq!(&pixel[..3], &[17, 81, 139]);
        }
    });
    eprintln!(
        "sandbox={sandbox} window grant, SDL software renderer and STREAMING_RENDER_DECODE_OUTPUT 999 us returned 65536 matching RGB pixels"
    );
    Ok(())
}

#[test]
#[ignore = "requires real SDK User workers, a C compiler and SDL_VIDEODRIVER=dummy"]
fn isolated_rgba_target() -> Result<()> {
    use streaming_client_sdk::Submission;
    assert_eq!(std::env::var("SDL_VIDEODRIVER")?, "dummy");
    for name in ["gl", "vk"] {
        let private = tempfile::tempdir()?;
        fixture(private.path(), Slot::Renderer, name, "window_claim")?;
        let native = factory::<VideoRenderer>(private.path(), Slot::Renderer, false)?;
        assert_eq!(
            (native.opengl(), native.vulkan()),
            (name == "gl", name == "vk")
        );
        let denied = factory::<VideoRenderer>(private.path(), Slot::Renderer, true)
            .err()
            .ok_or("worker accepted a native graphics window")?;
        assert!(
            denied
                .to_string()
                .contains("isolated media preflight failed"),
            "{denied}"
        );
    }
    eprintln!(
        "STREAMING_WINDOW_OPENGL and STREAMING_WINDOW_VULKAN selected in native tables, rejected before isolated open"
    );
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    fixture(root, Slot::Renderer, "pixels", "pixels")?;
    let sdl = sdl2::init()?;
    let video = sdl.video()?;
    let events = sdl.event_pump()?;
    let window = video.window("fixture", 256, 256).hidden().build()?;
    let check = |luma: u8, first: [u8; 3]| -> Result<()> {
        let surface = window
            .surface(&events)?
            .convert_format(sdl2::pixels::PixelFormatEnum::RGBA32)?;
        surface.with_lock(|bytes| {
            assert_eq!(bytes.len(), 256 * 256 * 4);
            for (i, pixel) in bytes.as_chunks::<4>().0.iter().enumerate() {
                let rgb = if i < 256 { first } else { [luma; 3] };
                assert_eq!(&pixel[..3], &rgb);
            }
        });
        Ok(())
    };
    for sandbox in [false, true] {
        let invalid = factory::<VideoRenderer>(root, Slot::Renderer, sandbox)?;
        assert!(invalid.open(video_open(MODE, Profile::H264)).is_err());
        let mut renderer = factory::<VideoRenderer>(root, Slot::Renderer, sandbox)?.renderer(
            MODE,
            Profile::H264,
            &window,
            Presentation::default(),
        )?;
        let mut pixels = vec![79; Profile::H264.size(MODE)];
        let meta = FrameMeta::default();
        assert!(renderer.submit(&pixels[..3], &meta, 0, 1, false).is_err());
        assert!(matches!(
            renderer.submit(&pixels, &meta, 999, 1, true)?,
            Submission::Accepted
        ));
        check(79, [0, 255, 0])?;
        pixels.fill(183);
        assert!(matches!(
            renderer.submit(&pixels, &meta, 0, 1, true)?,
            Submission::Skipped
        ));
        check(79, [0, 255, 0])?;
        renderer.reset();
        assert!(matches!(
            renderer.submit(&pixels, &meta, 0, 1, true)?,
            Submission::Accepted
        ));
        check(183, [255, 175, 0])?;
        assert!(matches!(
            renderer.submit(&pixels, &meta, 0, 2, false)?,
            Submission::Accepted
        ));
        check(183, [183; 3])?;
        eprintln!(
            "sandbox={sandbox} windowless renderer, 65536 RGB pixels per frame, reset, skip, clock and target rejection passed"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires real SDK User workers, a C compiler and SDL_VIDEODRIVER=dummy"]
fn isolated_rgba_layout() -> Result<()> {
    use streaming_client_sdk::Submission;
    let mode = Mode {
        width: 255,
        height: 253,
        fps: 60,
    };
    assert_eq!(std::env::var("SDL_VIDEODRIVER")?, "dummy");
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    fixture(root, Slot::Renderer, "layout", "isolated_layout")?;
    let sdl = sdl2::init()?;
    let video = sdl.video()?;
    let events = sdl.event_pump()?;
    let window = video
        .window("layout", mode.width, mode.height)
        .hidden()
        .build()?;
    for (name, ten, full, hdr, vsync, pacing) in [
        ("h264", false, false, false, false, false),
        ("h264-444", false, true, false, true, false),
        ("hevc10-hdr", true, false, true, false, true),
        ("hevc10-444", true, true, false, false, true),
        ("hevc10-444-hdr", true, true, true, true, true),
    ] {
        let profile = Profile::parse(name).unwrap();
        let sample = |plane: usize, x: usize, y: usize| (79 * plane + 3 * x + 11 * y) as u8;
        let mut input = Vec::new();
        for plane in 0..3 {
            let (width, height) = if full || plane == 0 {
                (255, 253)
            } else {
                (128, 127)
            };
            for y in 0..height {
                for x in 0..width {
                    let value = sample(plane, x, y);
                    if ten {
                        let bits = (u16::from(value) << 2) | (plane as u16 + 1);
                        input.extend_from_slice(&bits.to_le_bytes());
                    } else {
                        input.push(value);
                    }
                }
            }
        }
        assert_eq!(input.len(), profile.size(mode));
        for sandbox in [false, true] {
            let mut renderer = factory::<VideoRenderer>(root, Slot::Renderer, sandbox)?.renderer(
                mode,
                profile,
                &window,
                Presentation {
                    vsync,
                    pacing,
                    ..Presentation::default()
                },
            )?;
            assert!(!renderer.wants_decoder_output());
            let result = renderer.submit(&input, &FrameMeta::default(), 999, 9, false)?;
            assert!(matches!(result, Submission::Accepted));
            let surface = window
                .surface(&events)?
                .convert_format(sdl2::pixels::PixelFormatEnum::RGBA32)?;
            surface.with_lock(|bytes| {
                assert_eq!(bytes.len(), 255 * 253 * 4);
                for (i, pixel) in bytes.as_chunks::<4>().0.iter().enumerate() {
                    for (plane, flag) in [hdr, vsync, pacing].into_iter().enumerate() {
                        let div = if full || plane == 0 { 1 } else { 2 };
                        let color = sample(plane, i % 255 / div, i / 255 / div);
                        let extra = if ten { (plane as u8 + 1) << 6 } else { 0 };
                        let expected = (if flag { !color } else { color }) ^ extra;
                        assert_eq!(pixel[plane], expected, "{name} pixel {i}, plane {plane}");
                    }
                }
            });
            eprintln!(
                "sandbox={sandbox} {name}, hdr={hdr}, vsync={vsync}, pacing={pacing}, 64515 RGB pixels verified, clock withheld"
            );
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires real SDK User workers and a C compiler; on Linux use SDL_VIDEODRIVER=dummy"]
fn isolated_provider_callbacks() -> Result<()> {
    #[cfg(target_os = "linux")]
    assert_eq!(std::env::var("SDL_VIDEODRIVER")?, "dummy");
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    for slot in [
        Slot::SessionHooks,
        Slot::VideoFilter,
        Slot::VideoSource,
        Slot::VideoRepair,
    ] {
        fixture(root, slot, "callbacks", "isolated_callbacks")?;
    }
    #[cfg(target_os = "linux")]
    fixture(root, Slot::Renderer, "planar", "planar_provider")?;
    fixture(root, Slot::Audio, "exchange", "isolated_stream")?;
    fixture(root, Slot::Session, "exchange", "isolated_stream")?;
    recovery(root)?;
    for sandbox in [false, true] {
        let session = factory::<Session>(root, Slot::Session, sandbox)?.open(Open::default())?;
        crate::session::provider::check_ingress(|io| protocol::pump_fixture(&session, io));
        eprintln!("sandbox={sandbox} video, discontinuity, packet map and feedback passed");
        hooks_test(root, sandbox)?;
        audio_test(root, sandbox)?;
        filter_test(root, sandbox, false)?;
        #[cfg(target_os = "linux")]
        renderer_test(root, sandbox)?;
        source_test(root, sandbox)?;
        #[cfg(streaming_media)]
        repair_test(root, sandbox)?;
        eprintln!(
            "sandbox={sandbox} scoped hook events/requests, audio view, feedback, metrics, filter and padded RGBA/BGRA source passed"
        );
    }
    fixture(root, Slot::VideoFilter, "idle", "isolated_callbacks")?;
    for sandbox in [false, true] {
        filter_test(root, sandbox, true)?;
    }
    let pcm = tempfile::tempdir()?;
    fixture(pcm.path(), Slot::Audio, "pcm", "isolated_pcm")?;
    for sandbox in [false, true] {
        pcm_test(pcm.path(), sandbox)?;
    }
    for name in ["legacy", "focused"] {
        let tmp = tempfile::tempdir()?;
        fixture(tmp.path(), Slot::Desktop, name, "isolated_desktop")?;
        for sandbox in [false, true] {
            let mut mapper = factory::<Desktop>(tmp.path(), Slot::Desktop, sandbox)?.desktop()?;
            assert_eq!(mapper.extended(), name == "focused");
            crate::desktop::provider::FocusedEvent::check_mapper(&mut mapper);
            eprintln!("sandbox={sandbox} {name} desktop mapping, delegation and feedback passed");
        }
    }
    Ok(())
}

#[cfg(all(streaming_media, windows))]
fn repair_test(root: &Path, sandbox: bool) -> Result<()> {
    // Keep the test presenter in a separate trusted library. The policy
    // image gets no Win32 graphics imports, even on a headless station.
    #[repr(C)]
    struct Driver {
        device: Context,
        run: unsafe extern "C" fn(Context, RepairFn, i32) -> i32,
        cleanup: unsafe extern "C" fn(),
    }
    type Prepare = unsafe extern "C" fn(*mut Driver, i32) -> i32;
    let path = root.join("repair_warp.dll");
    if !path.exists() {
        assert!(
            Command::new(std::env::var_os("CC").unwrap_or_else(|| "gcc".into()))
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .args([
                    "-std=c11",
                    "-Wall",
                    "-Wextra",
                    "-Werror",
                    "-static-libgcc",
                    "-shared",
                    "-I../client/include",
                    "native/tests/repair_warp.c",
                    "-ld3d11",
                    "-ld3dcompiler",
                    "-o",
                ])
                .arg(&path)
                .status()?
                .success()
        );
    }
    let filename = CString::new(path.as_os_str().as_encoded_bytes())?;
    // SAFETY: the test presenter is built only from our own source in a
    // fresh temporary directory and its ABI is declared in repair_warp.c.
    let (library, driver) = unsafe {
        let library = sdl2::sys::SDL_LoadObject(filename.as_ptr());
        assert!(!library.is_null(), "{}", sdl2::get_error());
        let symbol = sdl2::sys::SDL_LoadFunction(library, c"repair_driver".as_ptr());
        assert!(!symbol.is_null(), "{}", sdl2::get_error());
        let prepare = std::mem::transmute::<Context, Prepare>(symbol);
        let mut driver = std::mem::MaybeUninit::uninit();
        let status = prepare(driver.as_mut_ptr(), i32::from(sandbox));
        assert_eq!(status, 0, "repair_warp.c line {status}");
        (library, driver.assume_init())
    };
    assert_eq!(!driver.device.is_null(), sandbox);
    let mut open = video_open(MODE, Profile::H264);
    if !sandbox {
        open.flags |= 8; // request the handle-free policy directly
    }
    let mut planner = factory::<VideoRepair>(root, Slot::VideoRepair, sandbox)?.open_with_device(
        open,
        driver.device,
        500,
    )?;
    assert_eq!(planner.module().api.capabilities, 8 | 16);
    let (ctx, repair) = planner.callback();
    // SAFETY: the driver and D3D device outlive the synchronous callback
    // and all presenter's resources are retired after the policy closes.
    let status = unsafe { (driver.run)(ctx, repair, i32::from(sandbox)) };
    drop(planner);
    unsafe {
        (driver.cleanup)();
        sdl2::sys::SDL_UnloadObject(library);
    }
    assert_eq!(status, 0, "repair_warp.c line {status}, isolated={sandbox}");
    eprintln!("sandbox={sandbox} DXGI repair metadata, bounded scheduling and rejection passed");
    Ok(())
}

#[cfg(all(streaming_media, not(windows)))]
fn repair_test(root: &Path, sandbox: bool) -> Result<()> {
    // Host side layout of StreamingAdaptiveRepairFrameV1 and its tails.
    #[repr(C)]
    #[derive(Default)]
    struct Schedule {
        decoded: u64,
        refresh: u32,
        period: u32,
        target: u64,
        fraction: f32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct Stall {
        wait: u32,
        fraction: f32,
    }
    #[repr(C)]
    struct Frame {
        size: u32,
        epoch: u32,
        id: u64,
        frame: *const FrameMeta,
        // next, yuv, next_yuv, context, back, target, user, draw_next
        unused: [Context; 8],
        previous: u64,
        now: u64,
        schedule: *mut Schedule,
        adaptive: u32,
        stall: *mut Stall,
        overlap: u64,
        decode: u64,
        draw: u64,
        handoff: u64,
        earliest: *mut u64,
        observe: u32,
    }
    let source = factory::<VideoRepair>(root, Slot::VideoRepair, sandbox)?;
    #[cfg(linux_pyrowave)]
    let mut planner = source.vulkan_repair(MODE, Profile::H264, 500)?;
    #[cfg(not(linux_pyrowave))]
    let mut planner = {
        let mut open = video_open(MODE, Profile::H264);
        open.flags |= 8;
        source.open_with_device(open, ptr::null_mut(), 500)?
    };
    assert_eq!(planner.module().api.capabilities, 8 | 16);
    #[cfg(linux_pyrowave)]
    assert!(planner.deadline_swap());
    let (ctx, repair) = planner.callback();
    for id in 1..=4u64 {
        let now = id * 16667;
        let meta = FrameMeta {
            tags: [id as u32, id as u32 * 1500, 1, 0],
            receive_us: now - 300,
            reassembled_us: now - 200,
            decode_submit_us: now - 150,
            capture_host_us: 8877,
            modeled_lead_us: 123,
            ..Default::default()
        };
        let mut schedule = Schedule {
            decoded: now - 100,
            refresh: 8000,
            ..Default::default()
        };
        let mut earliest = 0;
        let mut stall = Stall::default();
        let request = Frame {
            size: size_of::<Frame>() as u32,
            epoch: 1,
            id,
            frame: &meta,
            unused: [ptr::null_mut(); 8],
            previous: now - 14667,
            now,
            schedule: &mut schedule,
            adaptive: 1,
            stall: &mut stall,
            overlap: 17,
            decode: 101,
            draw: 102,
            handoff: 103,
            earliest: &mut earliest,
            observe: u32::from(id == 3),
        };
        let mut phase = 0;
        // SAFETY: the request and output slots remain live for this callback.
        let code = unsafe { repair(ctx, ptr::from_ref(&request).cast(), &mut phase) };
        if id == 4 {
            if sandbox {
                assert!(code < 0);
                assert_eq!((schedule.target, earliest, phase, stall.wait), (0, 0, 0, 0));
            } else {
                assert_eq!(schedule.target, now + 40000);
            }
            break;
        }
        assert_eq!(code, i32::from(id == 2));
        if id != 3 {
            assert_eq!(
                (schedule.target, schedule.period, earliest),
                (now + 2000, 16667, now + 500)
            );
        }
        if id == 2 {
            assert_eq!((phase, schedule.fraction, stall.wait), (2625, 0.75, 7000));
            assert!((stall.fraction - 1.125).abs() < 0.001);
        }
    }
    eprintln!("sandbox={sandbox} repair metadata, bounded scheduling and rejection passed");
    eprintln!(
        "sandbox={sandbox} STREAMING_REPAIR_VULKAN_FSR fraction 0.75 phase 2625 stall 7000, STREAMING_REPAIR_DEADLINE_SWAP advertised, Vulkan selector enabled={}",
        cfg!(linux_pyrowave)
    );
    Ok(())
}
