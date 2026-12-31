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
    let shared = std::env::var_os("STREAMING_REQUIRE_SHARED").is_some();
    let mut pixels = vec![0; 4 * mode.pixels()];
    for id in 1..=5 {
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
        // SAFETY: the test observer borrows this session's inputs only
        // during recording and writes exactly one RGBA8 layer.
        let result = drawing.around(|inputs| unsafe {
            streaming_test_vk_layer(display, inputs, &frame, pixels.as_mut_ptr(), pixels.len())
        });
        assert_eq!(result, 0, "{}", sdl2::get_error());
        let (calls, tx, rx) = Factories::<VideoDraw>::take_draw_traffic();
        assert_eq!(calls, 1);
        assert!(tx < 512, "unexpected image inputs");
        assert!(rx < 128 + 4 * 130 * 66, "oversized overlay reply");
        if shared || id == 3 || id == 4 {
            assert!(rx < 128, "unexpected layer pixels");
        }
        eprintln!("Vulkan overlay frame={id} bytes={tx}/{rx}");
        if id == 4 {
            assert!(drawing.panels.is_empty());
            continue;
        }
        assert_eq!(drawing.panels.len(), 1);
        // The diagnostic readback returns bottom-up GL rows. Check
        // every visible pixel, including the edges of newly exposed clips.
        let top = if id == 1 || id == 5 { 32 } else { 160 };
        let rgb = match id {
            1 => [255, 0, 0, 255],
            5 => [255, 0, 255, 255],
            _ => [0, 255, 0, 255],
        };
        for y in top..top + 64 {
            for x in 64..192 {
                let i = ((255 - y) * 256 + x) * 4;
                assert_eq!(pixels[i..i + 4], rgb, "frame {id}, x={x}, y={y}");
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

fn observe(pq: bool) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    fs::write(
        root.join("video-draw.probe.json"),
        r#"{"contract":"video-draw/1","id":"core.video-draw.probe","name":"Pixel probe"}"#,
    )?;
    Factories::<VideoDraw>::draw_fixture(root, "probe")?;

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
        unsafe { streaming_display_finish_draw(display) };
        drop(drawing);
        unsafe { streaming_display_close(display) };
    }
    Ok(())
}
