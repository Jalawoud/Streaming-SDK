//! A real SDK User plan worker on the Vulkan path. A separate, explicitly
//! picture-reading diagnostic layer returns measured samples from the finished
//! RGB10 image. Its software GL readback is confined to this test.
use super::*;
use crate::plugins::packaged::Slot;
use std::fs;

#[test]
#[ignore = "requires Linux SDK User isolation, Vulkan 1.3 and Mesa worker GL"]
fn isolated_effect_plan_vulkan() -> Result<()> {
    observe(false)
}

#[test]
#[ignore = "requires Linux SDK User isolation, Vulkan 1.3 and Mesa worker GL"]
fn isolated_vulkan_pq_halves() -> Result<()> {
    observe(true)
}

#[test]
#[ignore = "requires Linux SDK User isolation, Vulkan 1.3 and worker GL"]
fn isolated_vulkan_overlay_pixels() -> Result<()> {
    let shared = std::env::var_os("STREAMING_REQUIRE_SHARED").is_some();
    check_overlay(shared, false)?;
    if shared {
        check_overlay(shared, true)?;
    }
    Ok(())
}

fn check_overlay(shared: bool, sample: bool) -> Result<()> {
    unsafe extern "C" {
        fn streaming_test_vk_layer(
            display: *mut c_void,
            inputs: *mut DrawInputs,
            meta: *const FrameMeta,
            pixels: *mut u8,
            length: usize,
        ) -> i32;
    }
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    Factories::<VideoDraw>::take_shared_draws();
    Factories::<VideoDraw>::draw_fixture(root, "marker")?;
    let mode = Mode {
        width: 256,
        height: 256,
        fps: 60,
    };
    let profile = Profile::parse("pyrowave10").unwrap();
    let planes = vec![0; profile.size(mode)];
    let draws = Factories::<VideoDraw>::isolated_fixture(Slot::VideoDraw, root)?;
    // SAFETY: private headless display and decoder-owned planes, as below.
    let display = unsafe {
        streaming_display_open_input(
            std::ptr::null_mut(),
            profile.0,
            256,
            256,
            0,
            1,
            0,
            0,
            std::ptr::null(),
            0,
            0,
            Input::Decoder,
        )
    };
    assert!(!display.is_null(), "{}", sdl2::get_error());
    let device = NonNull::new(unsafe { streaming_display_draw_device(display) })
        .ok_or_else(sdl2::get_error)?;
    let mut drawing = Drawing::open_backend(
        draws,
        Factories::default(),
        mode,
        profile,
        device,
        STREAMING_DRAW_VULKAN,
    )?;
    let mut pixels = vec![0; 4 * mode.pixels()];
    for id in 1..=8 {
        let frame = FrameMeta {
            tags: [id, id * 1500, 1, 0],
            ..Default::default()
        };
        assert_eq!(
            unsafe { streaming_display_upload(display, planes.as_ptr(), planes.len()) },
            1
        );
        Factories::<VideoDraw>::take_draw_traffic();
        pixels.fill(0x55);
        // Frame 3 requests a private target without asking for a repaint.
        // Its green band must survive the switch from direct sampling.
        let direct = sample && id != 3;
        let (dst, len) = if direct {
            (std::ptr::null_mut(), 0)
        } else {
            (pixels.as_mut_ptr(), pixels.len())
        };
        // SAFETY: the observer borrows this session's inputs only during
        // recording. A null destination checks the loan without readback.
        let result = drawing
            .around(|inputs| unsafe { streaming_test_vk_layer(display, inputs, &frame, dst, len) });
        assert_eq!(result, 0, "{}", sdl2::get_error());
        let (calls, tx, rx) = Factories::<VideoDraw>::take_draw_traffic();
        assert_eq!(calls, 1);
        assert!(tx < 512, "unexpected image inputs");
        assert!(rx < 128 + 4 * 130 * 66, "oversized overlay reply");
        if shared || (3..=6).contains(&id) {
            assert!(rx < 128, "unexpected layer pixels");
        }
        eprintln!("Vulkan overlay frame={id} bytes={tx}/{rx} direct={direct}");
        if (4..=6).contains(&id) {
            assert!(drawing.panels.is_empty());
            continue;
        }
        assert_eq!(drawing.panels.len(), 1);
        if direct {
            continue;
        }
        // The diagnostic readback returns bottom-up GL rows. Check
        // every visible pixel, including the edges of newly exposed clips.
        let top = if id == 1 || id == 7 { 32 } else { 160 };
        let rgb = match id {
            1 => [255, 0, 0, 255],
            7 => [255, 0, 255, 255],
            _ => [0, 255, 0, 255],
        };
        for y in top..top + 64 {
            for x in 64..192 {
                let i = ((255 - y) * 256 + x) * 4;
                let expected = if id == 8 || id == 7 && x >= 128 {
                    [0; 4]
                } else {
                    rgb
                };
                assert_eq!(pixels[i..i + 4], expected, "frame {id}, x={x}, y={y}");
            }
        }
    }
    unsafe { streaming_display_finish_draw(display) };
    drop(drawing);
    unsafe { streaming_display_close(display) };
    if shared {
        assert_eq!(Factories::<VideoDraw>::take_shared_draws(), (0, 1));
    }
    Ok(())
}

fn stage_probe(root: &std::path::Path) -> Result<()> {
    fs::write(
        root.join("video-draw.probe.json"),
        r#"{"contract":"video-draw/1","id":"core.video-draw.probe","name":"Pixel probe"}"#,
    )?;
    Factories::<VideoDraw>::draw_fixture(root, "probe")
}

fn observe(pq: bool) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    stage_probe(root)?;

    let mode = Mode {
        width: 256,
        height: 256,
        fps: 60,
    };
    let profile = Profile::parse(if pq { "pyrowave10-hdr" } else { "pyrowave10" }).unwrap();
    let mut planes = vec![0; profile.size(mode)];
    for (i, word) in planes.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        let y = match i % 256 {
            0..16 => 128_u16,
            16..32 => 144,
            32..128 => 240,
            _ => 764,
        };
        word.copy_from_slice(&(if i < mode.pixels() { y } else { 512 }).to_le_bytes());
    }
    let mut reference = None;
    let cases = [(0, false), (1, false), (1, true), (2, false), (2, true)];
    for &(count, isolated) in &cases[..if pq { 3 } else { 5 }] {
        if pq && count == 1 && !isolated {
            fs::write(
                root.join("video-draw.halves.json"),
                r#"{"contract":"video-draw/1","id":"core.video-draw.halves","name":"Swap halves","claims":["picture.effect"]}"#,
            )?;
            Factories::<VideoDraw>::draw_fixture(root, "halves")?;
        } else if count == 1 && !isolated {
            Factories::<VideoDraw>::draw_package(root, "plan")?;
        } else if count == 2 && !isolated {
            Factories::<VideoDraw>::draw_stack(root)?;
        }
        // SAFETY: a private, headless display with the normal planar decoder
        // input. No desktop windows or untrusted device handles.
        let display = unsafe {
            streaming_display_open_input(
                std::ptr::null_mut(),
                profile.0,
                256,
                256,
                i32::from(pq),
                1,
                0,
                0,
                std::ptr::null(),
                0,
                0,
                Input::Decoder,
            )
        };
        assert!(!display.is_null(), "{}", sdl2::get_error());
        let device = NonNull::new(unsafe { streaming_display_draw_device(display) })
            .ok_or_else(sdl2::get_error)?;
        let (draws, leases) = if pq && count == 1 && !isolated {
            (
                Factories::<VideoDraw>::trusted_vulkan_with_probe(root)?,
                Default::default(),
            )
        } else if !pq && count > 0 {
            Factories::<VideoDraw>::plan_group(root, isolated)?
        } else {
            (
                Factories::<VideoDraw>::isolated_fixture(Slot::VideoDraw, root)?,
                Default::default(),
            )
        };
        assert_eq!(leases.len(), if pq { 0 } else { count });
        let mut drawing = Some(Drawing::open_backend(
            draws,
            Factories::default(),
            mode,
            profile,
            device,
            STREAMING_DRAW_VULKAN,
        )?);
        Factories::<VideoDraw>::take_shared_draws();
        drawing.as_mut().unwrap().start_benchmark();
        for id in 1..=if pq || count == 2 { 4 } else { 2 } {
            if !pq && id == 3 {
                leases["core.video-draw.plan"].revoke();
            } else if !pq && id == 4 {
                leases["core.video-draw.upscale"].revoke();
            }
            assert_eq!(
                unsafe { streaming_display_upload(display, planes.as_ptr(), planes.len()) },
                1
            );
            let frame = FrameMeta {
                tags: [id, id * 1500, 3, u32::from(pq)],
                ..Default::default()
            };
            Factories::<VideoDraw>::take_draw_traffic();
            assert_eq!(
                with_drawing(&mut drawing, display, id.into(), || unsafe {
                    streaming_display_draw_frame(
                        display,
                        2 | i32::from(pq),
                        0.,
                        std::ptr::null(),
                        0,
                        0,
                        0,
                        0,
                        std::ptr::null(),
                        -1,
                        &frame,
                    )
                }),
                0,
                "{}",
                sdl2::get_error()
            );
            // The diagnostic layer always transfers an image. A plan adds
            // no frame exchange. A worker callback does transfer an image.
            let (calls, _, received) = Factories::<VideoDraw>::take_draw_traffic();
            assert_eq!(calls, 1 + usize::from(pq && isolated));
            let (pairs, _) = Factories::<VideoDraw>::take_shared_draws();
            if pq && isolated {
                let shared = std::env::var_os("STREAMING_REQUIRE_SHARED").is_some();
                if shared {
                    assert_eq!(
                        pairs,
                        usize::from(id == 1),
                        "expected one retained effect pair"
                    );
                    assert!(received < 4096, "unexpected effect pixel reply");
                } else if pairs == 0 && id == 1 {
                    assert!(received >= 256 * 256 * 4, "expected pixel fallback");
                }
            } else {
                assert_eq!(pairs, 0);
            }
            let panels = &drawing.as_ref().unwrap().panels;
            assert_eq!(panels.len(), 1);
            let codes = panels[0].area.map(|v| (1024. * v).round() as i32);
            if pq {
                eprintln!(
                    "Vulkan PQ_BT2020 halves={count} isolated={isolated} calls={calls} frame={id} RGB10 {codes:?}"
                );
                let expected = if count == 0 {
                    [764, 764, 128, 144]
                } else {
                    [240, 240, 764, 764]
                };
                assert_eq!(codes, expected);
                continue;
            }
            eprintln!(
                "Vulkan plans={count} isolated={isolated} frame={id}, RGB10 [flat min, max, left band, right band]={codes:?}"
            );
            if id == 3 {
                // The scale contributor has no dither. Its threshold of
                // four still smooths this pair of nearby RGB10 bands.
                assert_eq!(codes[..2], [764, 764]);
                assert!((130..=132).contains(&codes[2]));
                assert!((140..=142).contains(&codes[3]));
            } else if count > 0 && id < 3 {
                assert_eq!(codes[..2], [763, 765]);
                assert!((130..=132).contains(&codes[2]));
                assert!((140..=142).contains(&codes[3]));
                if isolated || count == 2 {
                    assert_eq!(
                        reference,
                        Some(codes),
                        "isolated and trusted RGB10 samples differ"
                    );
                } else {
                    reference = Some(codes);
                }
            } else {
                assert_eq!(codes, [764, 764, 128, 144]);
            }
        }
        // Count each shader pass once, even with two contributors. Neither
        // an ordinary callback nor a revoked plan should count as a plan.
        let expected = match (pq, count) {
            (false, 1) => (2, 2, 2, 2),
            (false, 2) => (3, 3, 3, 2),
            _ => (0, 0, 0, 0),
        };
        assert_eq!(drawing.as_ref().unwrap().measured_plans(), expected);
        unsafe { streaming_display_finish_draw(display) };
        drop(drawing);
        unsafe { streaming_display_close(display) };
    }
    Ok(())
}

/// Keep the two real package bindings in one isolated worker. A separate
/// test-only probe can read the finished picture. The neutral background
/// cannot satisfy either of the alternating corner checks by itself.
#[test]
#[ignore = "requires the isolated Scaler fixture, Vulkan 1.3 and worker GL"]
fn isolated_vulkan_scaler_pixels() -> Result<()> {
    use crate::plugins::native::VideoFilter;
    let package = std::path::PathBuf::from(
        std::env::var_os("STREAMING_TEST_PLUGINS").ok_or("set STREAMING_TEST_PLUGINS")?,
    )
    .join("scaler/core-plugins");
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    for file in [
        "core.video-draw.xanderfrangos.scaler.so",
        "video-filter.xanderfrangos.scaler.json",
        "video-draw.xanderfrangos.scaler.json",
    ] {
        fs::copy(package.join(file), root.join(file))?;
    }
    stage_probe(root)?;
    let mode = Mode {
        width: 128,
        height: 128,
        fps: 60,
    };
    let output = Mode {
        width: 256,
        height: 256,
        fps: 60,
    };
    let shared = std::env::var_os("STREAMING_REQUIRE_SHARED").is_some();
    for codec in [
        "pyrowave",
        "pyrowave-444",
        "pyrowave10",
        "pyrowave10-hdr",
        "pyrowave10-444-hdr",
    ] {
        let profile = Profile::parse(codec).unwrap();
        let pq = codec.ends_with("-hdr");
        let unit = if profile.ten() { 2 } else { 1 };
        let mut planes = vec![128; profile.size(mode)];
        let mut background = vec![128; profile.size(output)];
        if profile.ten() {
            for plane in [&mut planes, &mut background] {
                for word in plane.as_chunks_mut::<2>().0 {
                    word.copy_from_slice(&512_u16.to_le_bytes());
                }
            }
        }
        let mut filters = Factories::<VideoFilter>::isolated_fixture(Slot::VideoFilter, root)?;
        let mut draws = Factories::<VideoDraw>::isolated_fixture(Slot::VideoDraw, root)?;
        filters.prepare_frame_copy(&mut draws, mode, profile)?;
        let mut filter = filters.filter(mode, profile)?;
        assert_eq!(filter.running().count(), 1);
        // SAFETY: offscreen display, no window or borrowed decoder device.
        let display = unsafe {
            streaming_display_open_input(
                std::ptr::null_mut(),
                profile.0,
                256,
                256,
                i32::from(pq),
                1,
                0,
                0,
                std::ptr::null(),
                0,
                0,
                Input::Decoder,
            )
        };
        assert!(!display.is_null(), "{}", sdl2::get_error());
        let device = NonNull::new(unsafe { streaming_display_draw_device(display) })
            .ok_or_else(sdl2::get_error)?;
        let mut drawing = Some(Drawing::open_backend(
            draws,
            Factories::default(),
            mode,
            profile,
            device,
            STREAMING_DRAW_VULKAN,
        )?);
        Factories::<VideoDraw>::take_shared_draws();
        for id in 1..=4u32 {
            let frame = FrameMeta {
                tags: [id, id * 1500, 3, u32::from(pq)],
                ..Default::default()
            };
            for (i, code) in planes[..mode.pixels() * unit]
                .chunks_exact_mut(unit)
                .enumerate()
            {
                let right = (i % 128) >= 64;
                let bottom = (i / 128) >= 64;
                let level: u8 = if right ^ bottom ^ (id % 2 == 0) {
                    60
                } else {
                    191
                };
                if unit == 1 {
                    code[0] = level;
                } else {
                    code.copy_from_slice(&(u16::from(level) * 4).to_le_bytes());
                }
            }
            filter[0].filter(&mut planes, &frame)?;
            Factories::<VideoDraw>::take_draw_traffic();
            // SAFETY: complete planar input and metadata stay live during submission.
            assert_eq!(
                unsafe { streaming_display_upload(display, background.as_ptr(), background.len()) },
                1
            );
            assert_eq!(
                with_drawing(&mut drawing, display, id.into(), || unsafe {
                    streaming_display_draw_frame(
                        display,
                        2 | i32::from(pq),
                        0.,
                        std::ptr::null(),
                        0,
                        0,
                        0,
                        0,
                        std::ptr::null(),
                        -1,
                        &frame,
                    )
                }),
                0,
                "{}",
                sdl2::get_error()
            );
            let (calls, _, received) = Factories::<VideoDraw>::take_draw_traffic();
            assert_eq!(calls, 2);
            if shared {
                assert!(received < 4096, "unexpected pixel response");
            }
            let panels = &drawing.as_ref().unwrap().panels;
            assert_eq!(panels.len(), 1);
            let codes = panels[0].area.map(|v| (1024. * v).round() as i32);
            eprintln!("Scaler {codec} frame={id} RGB10 {codes:?}");
            // The probe reads the bottom row in GL coordinates, from
            // the right half first. Check both sides and the row flip.
            let expected = if id % 2 == 1 {
                [764, 764, 240, 240]
            } else {
                [240, 240, 764, 764]
            };
            for (v, want) in codes.into_iter().zip(expected) {
                assert!((v - want).abs() <= 8, "{codec}: {codes:?} vs {expected:?}");
            }
        }
        let pairs = Factories::<VideoDraw>::take_shared_draws();
        if shared {
            assert_eq!(pairs, (1, 1), "expected one effect and one probe overlay");
        }
        unsafe { streaming_display_finish_draw(display) };
        drop(drawing);
        drop(filter);
        unsafe { streaming_display_close(display) };
    }
    Ok(())
}
