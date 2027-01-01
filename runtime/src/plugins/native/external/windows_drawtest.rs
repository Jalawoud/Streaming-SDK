//! Run with STREAMING_TEST_PLUGINS pointing to the six packages' build/out.
//! The WARP presenter uses only the player-owned proxies returned by bridge.
use super::{abi, bridge};
use std::{ffi::c_void, path::PathBuf};

#[cfg(target_env = "gnu")]
mod history;

unsafe extern "C" {
    fn streaming_test_external_draw(
        mode: u32,
        draw: *const c_void,
        draw_channel: abi::Context,
        aux: *const c_void,
        aux_channel: abi::Context,
        overlay: *const c_void,
        overlay_channel: abi::Context,
        keyboard: *const c_void,
        keyboard_channel: abi::Context,
    ) -> i32;
}

#[test]
#[ignore = "requires Windows AppContainer, WARP and the external client-plugins fixture"]
fn isolated_draw_windows() -> crate::control::Result<()> {
    let root = PathBuf::from(
        std::env::var_os("STREAMING_TEST_PLUGINS").ok_or("set STREAMING_TEST_PLUGINS")?,
    );
    let shared = std::env::var_os("STREAMING_REQUIRE_SHARED").is_some();
    let visible = std::env::var("BENCH_OVERLAYS").as_deref() == Ok("visible");
    let mapped = std::env::var_os("STREAMING_REQUIRE_MAPPED_LAYER").is_some();
    if std::env::var_os("BENCH_REQUIRE_120").is_some() && !(visible && shared) {
        return Err("a hardware composite with visible Graphs is required for timing".into());
    }
    for (mode, folder, library, name) in [
        (0, "scaler", "video-draw.xanderfrangos.scaler", "scaler"),
        (
            1,
            "controllers",
            "controller-source.xanderfrangos.pads",
            "moonlight-menu",
        ),
        (2, "graphs", "video-draw.xanderfrangos.graphs", "graphs"),
    ] {
        if shared && mode != 0 {
            continue;
        }
        let path = root
            .join(folder)
            .join("core-plugins")
            .join(format!("core.{library}.dll"));
        // Resolve the effect and copy through the same binding and
        // authorization code as playback, in the same order.
        let (draw, aux) = if mode == 0 {
            use super::super::Slot;
            let package = path.parent().ok_or("missing fixture directory")?;
            let mut draw = Slot::VideoDraw.arranged(package, &[])?.plugins;
            let mut copy = Slot::VideoFilter.arranged(package, &[])?.plugins;
            assert_eq!((draw.len(), copy.len()), (1, 1));
            let draw = draw.remove(0).provider;
            let copy = copy.remove(0).provider;
            assert_eq!(draw.path(), path);
            assert_eq!(copy.path(), path);
            assert!(draw.standalone_picture() && copy.standalone_picture());
            (
                super::bridge_provider(&draw)?,
                super::bridge_provider(&copy)?,
            )
        } else {
            (
                bridge(
                    &format!("core.video-draw.xanderfrangos.{name}"),
                    "video-draw/1",
                    &path,
                )?,
                bridge(
                    &format!("core.desktop-input.xanderfrangos.{name}"),
                    "desktop-input/1",
                    &path,
                )?,
            )
        };
        let graphs = if mode == 0 && visible {
            let panel = root.join("graphs/core-plugins/core.video-draw.xanderfrangos.graphs.dll");
            Some((
                bridge(
                    "core.video-draw.xanderfrangos.graphs",
                    "video-draw/1",
                    &panel,
                )?,
                bridge(
                    "core.desktop-input.xanderfrangos.graphs",
                    "desktop-input/1",
                    &panel,
                )?,
            ))
        } else {
            None
        };
        let (panel, panel_ctx, keys, keys_ctx) = match &graphs {
            Some((p, k)) => (p.table.cast(), p.context, k.table.cast(), k.context),
            None => (
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
            ),
        };
        // SAFETY: all tables and contexts remain live until the presenter
        // has released every callback instance and D3D11 resource.
        let line = unsafe {
            streaming_test_external_draw(
                if shared && graphs.is_some() && !mapped {
                    4
                } else if shared {
                    3
                } else {
                    mode
                },
                draw.table.cast(),
                draw.context,
                aux.table.cast(),
                aux.context,
                panel,
                panel_ctx,
                keys,
                keys_ctx,
            )
        };
        assert_eq!(line, 0, "{folder} failed at external_draw_warp.cpp:{line}");
    }
    Ok(())
}

#[cfg(target_env = "gnu")]
#[test]
#[ignore = "requires Windows AppContainer, D3D11 and a GNU C compiler"]
fn isolated_effect_plans_windows() -> crate::control::Result<()> {
    use super::super::{Factories, Mode, Profile, VideoDraw, video_open};
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    Factories::<VideoDraw>::draw_package(root, "plan")?;
    let stack = tempfile::tempdir()?;
    Factories::<VideoDraw>::draw_stack(stack.path())?;
    let mode = Mode {
        width: 128,
        height: 64,
        fps: 60,
    };
    let mut reference = None;
    for sandbox in [false, true] {
        let mut plans = vec![];
        let mut owners = vec![];
        for (sharp, deband, dither) in [
            (false, 0, 0),
            (true, 0, 0),
            (false, 8, 0),
            (false, 0, 2),
            (true, 8, 2),
        ] {
            Factories::<VideoDraw>::set_plan(root, sharp, deband, dither)?;
            Factories::<VideoDraw>::take_draw_traffic();
            let (factories, grants) = Factories::<VideoDraw>::plan_fixture(root, sandbox)?;
            let opened =
                factories.open(video_open(mode, Profile::H264), std::ptr::null_mut(), 0)?;
            let traffic = Factories::<VideoDraw>::take_draw_traffic();
            assert_eq!(sandbox, traffic.0 != 0);
            let (_, value) = opened.effect_plan().ok_or("plan was not active")?;
            assert_eq!(
                (value.scale, value.deband, value.dither),
                (sharp.into(), deband, dither)
            );
            assert_eq!(Factories::<VideoDraw>::take_draw_traffic(), (0, 0, 0));
            plans.push(value);
            owners.push((opened, grants));
            eprintln!("sandbox={sandbox}, {value:?}, setup traffic={traffic:?}");
        }
        // Feed the combined case from two independently authorized plugins
        // into the same production shader used for the single-effect cases.
        let (factory, leases) = Factories::<VideoDraw>::plan_group(stack.path(), sandbox)?;
        let group = factory.open(video_open(mode, Profile::H264), std::ptr::null_mut(), 0)?;
        assert_eq!(group.running().count(), 2);
        let (_, combined) = group.effect_plan().ok_or("missing cooperative plan")?;
        assert_eq!(plans[4], combined);
        plans[4] = combined;
        eprintln!("sandbox={sandbox} D3D11 combined case from two plans {combined:?}");
        let pixels = check_dxgi_plans(&plans);
        leases["core.video-draw.upscale"].revoke();
        assert_eq!(group.effect_plan().unwrap().1.scale, 0);
        leases["core.video-draw.plan"].revoke();
        assert!(group.effect_plan().is_none());
        for (opened, grants) in owners {
            grants.revoke();
            assert!(opened.effect_plan().is_none());
            let live = opened[0].module().live.as_ref().unwrap();
            assert!(!live.editable());
            assert!(live.apply("deband", &6.into(), Default::default()).is_err());
        }
        if let Some(expected) = &reference {
            assert!(
                &pixels == expected,
                "AppContainer and trusted pixels differ"
            );
        } else {
            reference = Some(pixels);
        }
    }
    Ok(())
}

#[cfg(target_env = "gnu")]
fn check_dxgi_plans(plans: &[super::super::draw::EffectPlan]) -> Vec<u32> {
    use super::super::draw::EffectPlan;
    unsafe extern "C" {
        fn streaming_test_dxgi_effect(
            plans: *const EffectPlan,
            hardware: i32,
            output: *mut u32,
            count: usize,
        ) -> i32;
    }

    let hardware = std::env::var_os("STREAMING_REQUIRE_HARDWARE").is_some();
    assert_eq!(plans.len(), 5);
    let mut pixels = vec![0; 2 * 6 * 256 * 128];
    // SAFETY: five checked records and two sets of six 256x128 surfaces.
    // The test uses only a trusted offscreen D3D11 device and retains no pointers.
    let line = unsafe {
        streaming_test_dxgi_effect(
            plans.as_ptr(),
            i32::from(hardware),
            pixels.as_mut_ptr(),
            pixels.len(),
        )
    };
    assert_eq!(line, 0, "offscreen test failed at dxgi_effect.c:{line}");
    pixels
}

#[cfg(target_env = "gnu")]
#[test]
#[ignore = "requires Windows AppContainer, D3D11 and the external Picture Effects fixture"]
fn isolated_picture_settings_windows() -> crate::control::Result<()> {
    use super::super::{Factories, Mode, Profile, VideoDraw, video_open};
    let root = PathBuf::from(
        std::env::var_os("STREAMING_TEST_PLUGINS").ok_or("set STREAMING_TEST_PLUGINS")?,
    )
    .join("picture-effects/core-plugins");
    let mode = Mode {
        width: 128,
        height: 64,
        fps: 60,
    };
    let (factory, lease) = Factories::<VideoDraw>::plan_fixture(&root, true)?;
    let opened = factory.open(video_open(mode, Profile::H264), std::ptr::null_mut(), 0)?;
    assert_eq!(opened.running().count(), 1);
    assert!(
        opened[0]
            .module()
            .external_owner::<super::Owner>()
            .is_some()
    );
    let live = opened[0].module().live.as_ref().ok_or("no live settings")?;
    let mut plans = vec![];
    for (sharp, debanding, dithering, want) in [
        (false, "Off", "Off", (0, 0, 0)),
        (true, "Off", "Off", (1, 0, 0)),
        (false, "Strong", "Off", (0, 8, 0)),
        (false, "Off", "Normal", (0, 0, 2)),
        (true, "Strong", "Normal", (1, 8, 2)),
    ] {
        live.apply("sharp", &sharp.into(), Default::default())?;
        live.apply("debanding", &debanding.into(), Default::default())?;
        live.apply("dithering", &dithering.into(), Default::default())?;
        let (_, plan) = opened.effect_plan().ok_or("missing live effect plan")?;
        assert_eq!((plan.scale, plan.deband, plan.dither), want);
        plans.push(plan);
    }
    check_dxgi_plans(&plans);
    lease.revoke();
    assert!(opened.effect_plan().is_none());
    assert!(
        live.apply("sharp", &false.into(), Default::default())
            .is_err()
    );
    Ok(())
}

#[cfg(all(sdl_controllers, target_env = "gnu"))]
#[test]
#[ignore = "requires AppContainer, WARP, the keyboard-only overlay and no physical controllers"]
fn isolated_keyboard_menu_controller() -> crate::control::Result<()> {
    use super::super::{
        Controllers, Factories, Factory, Mode, Profile, Slot, VideoDraw,
        draw::{D3D11, LayerFn},
    };
    use crate::desktop::Panel;
    use std::ptr::{self, NonNull};

    unsafe extern "C" {
        fn streaming_test_panel_open(device: *mut *mut c_void) -> *mut c_void;
        fn streaming_test_panel_close(screen: *mut c_void);
        fn streaming_test_panel_read(
            screen: *mut c_void,
            owner: *mut c_void,
            layer: LayerFn,
            id: u32,
            pixels: *mut u32,
            count: usize,
        ) -> i32;
    }

    struct Screen(NonNull<c_void>);
    impl Drop for Screen {
        fn drop(&mut self) {
            // SAFETY: unique fixture, after all draws below have retired.
            unsafe { streaming_test_panel_close(self.0.as_ptr()) };
        }
    }
    let root = PathBuf::from(std::env::var("STREAMING_TEST_KEYBOARD_MENU_DIR")?).canonicalize()?;
    let mut device = ptr::null_mut();
    // SAFETY: on success the screen owns the returned D3D11 device.
    let screen = Screen(
        NonNull::new(unsafe { streaming_test_panel_open(&mut device) })
            .ok_or("no WARP test device")?,
    );
    let mode = Mode {
        width: 480,
        height: 270,
        fps: 60,
    };
    let draws = Factories::<VideoDraw>::isolated_fixture(Slot::VideoDraw, &root)?.draw(
        mode,
        Profile::H264,
        NonNull::new(device).ok_or("no D3D11 device")?,
        D3D11,
    )?;
    let (index, layer) = draws.layers().next().ok_or("missing menu layer")?;
    let draw = &draws[index];
    let mut id = 0;
    Factory::<Controllers>::exercise_keyboard_menu(&root, (960, 540), || {
        let mut pixels = vec![0u32; 960 * 540];
        id += 1;
        // SAFETY: this calls the live host proxy on the device's owning
        // thread and writes no more than the exact pixel count supplied.
        let visible = unsafe {
            streaming_test_panel_read(
                screen.0.as_ptr(),
                draw.context(),
                layer,
                id,
                pixels.as_mut_ptr(),
                pixels.len(),
            )
        };
        assert!(matches!(visible, 0 | 1), "invalid WARP menu frame");
        let panel = (visible == 1).then(|| Panel {
            name: draw.name().to_owned(),
            image: draw.overlay_image(),
            focus: true,
            ..Default::default()
        });
        let colors = pixels.into_iter().flat_map(u32::to_le_bytes).collect();
        Ok((colors, panel))
    })
}
