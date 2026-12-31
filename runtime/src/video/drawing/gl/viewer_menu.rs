use super::*;
use crate::{
    control::Cancellation,
    plugins::native::Instance,
    viewer::{Scope, Viewer, navigation::Cursor},
};
use std::sync::Arc;
use streaming_client_plugins::{Manager, Paths, client_protocol::Protocol};

fn poll(hook: &mut Instance<Stream>, scope: &mut Scope, now: u64, expected: &str) -> Result<()> {
    poll_approved(hook, scope, now, expected, "1 allow")
}

fn poll_approved(
    hook: &mut Instance<Stream>,
    scope: &mut Scope,
    now: u64,
    expected: &str,
    approval: &str,
) -> Result<()> {
    let (tx, _rx) = std::sync::mpsc::sync_channel(2);
    let stop = Cancellation::default();
    let mut seen = false;
    hook.poll(
        now,
        &mut [0; 1024],
        &tx,
        |_, _| panic!("unexpected network message"),
        |_| panic!("unexpected connected call"),
        |tag, bytes| {
            let op: serde_json::Value = serde_json::from_slice(bytes)?;
            assert_eq!(op["op"], expected);
            seen = true;
            scope.request(&stop, tag, bytes)
        },
    );
    assert!(seen);
    if scope.waiting() {
        assert_eq!(expected, "snapshot");
        scope.answer(approval);
        let (tag, reply) = scope.complete(&stop).ok_or("no access decision")?;
        let payload = reply.ok_or("menu scope unavailable")?;
        let snapshot: serde_json::Value = serde_json::from_slice(&payload)?;
        assert_eq!(snapshot["navigation"], serde_json::json!([]));
        hook.result(tag, true, &payload);
    }
    Ok(())
}

// A real isolated draw, input and hook module. Use synthetic pad samples,
// explicit test approval and a disposable offscreen GL compositor.
#[test]
#[ignore = "requires the optional migrated menu with navigation.menu, Linux isolation and GL 3.3"]
fn isolated_viewer_menu_navigation() -> Result<()> {
    exercise_menu(Open::Primary)
}

#[test]
#[ignore = "requires the optional isolated menu fixture with navigation.menu and GL 3.3"]
fn isolated_viewer_menu_shared_navigation() -> Result<()> {
    exercise_menu(Open::Shared)
}

#[cfg(sdl_controllers)]
#[test]
#[ignore = "requires a companion menu, GL 3.3 and no physical controllers"]
fn isolated_viewer_menu_additional_shortcut() -> Result<()> {
    exercise_menu(Open::Additional)
}

#[cfg(sdl_controllers)]
#[test]
#[ignore = "requires a companion menu, GL 3.3 and no physical controllers"]
fn isolated_viewer_menu_standard_shortcut_swapped_faces() -> Result<()> {
    exercise_menu(Open::StandardSwapped)
}

#[cfg(sdl_controllers)]
#[test]
#[ignore = "requires an isolated controller translating the primary shortcut, GL 3.3 and no physical controllers"]
fn isolated_viewer_menu_translated_pulse() -> Result<()> {
    exercise_menu(Open::Translated)
}

#[test]
#[ignore = "requires the optional isolated menu fixture and GL 3.3"]
fn isolated_viewer_menu_local_request() -> Result<()> {
    exercise_menu(Open::Local)
}

#[test]
#[ignore = "requires an isolated menu configured for Start+Select and both navigation extensions"]
fn isolated_viewer_menu_shortcut() -> Result<()> {
    exercise_menu(Open::Custom)
}

#[derive(PartialEq)]
enum Open {
    Primary,
    Local,
    Custom,
    Shared,
    #[cfg(sdl_controllers)]
    Additional,
    #[cfg(sdl_controllers)]
    StandardSwapped,
    #[cfg(sdl_controllers)]
    Translated,
}

fn exercise_menu(opening: Open) -> Result<()> {
    let custom = opening == Open::Custom;
    let local = opening == Open::Local;
    #[cfg(sdl_controllers)]
    let (additional, swapped, translated) = (
        opening == Open::Additional,
        opening == Open::StandardSwapped,
        opening == Open::Translated,
    );
    #[cfg(not(sdl_controllers))]
    let (additional, swapped, translated) = (false, false, false);
    let shared = opening == Open::Shared || additional || swapped;
    let variable = if custom {
        "STREAMING_TEST_MENU_SHORTCUT_DIR"
    } else {
        "STREAMING_TEST_MENU_DIR"
    };
    let root = PathBuf::from(std::env::var(variable)?).canonicalize()?;
    let tmp = tempfile::tempdir()?;
    let manager = Arc::new(Manager::new(
        "test.menu",
        "1.0.0",
        Paths {
            private_data: Some(tmp.path().into()),
            bundled_plugins: Some(root.clone()),
        },
    )?);
    let protocol = Protocol::select(&mut manager.preferences())?;
    let sdl = sdl2::init()?;
    let video = sdl.video()?;
    let window = video
        .window("isolated navigation", W, H)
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
    let mut drawing = open(&canvas, &root)?;
    let keys = Factories::<Desktop>::isolated_fixture(Slot::Desktop, &root)?.desktop()?;
    assert_eq!(keys.running().count(), 1);
    let mut hooks = Plugins::<Stream>::isolated_hooks(&root, MODE)?;
    let state = Arc::new(Viewer::default());
    state.profile(20000, true, None);
    let hooks_selection = manager.preferences().arrange(Slot::SessionHooks)?;
    let share = protocol.share(hooks_selection.plugins[0].provider.id());
    let captures = share
        .plan
        .viewer
        .contains(&streaming_client_plugins::negotiation::ViewerGrant::NavigationCapture);
    if custom {
        assert!(
            captures
                && share.plan.viewer.contains(
                    &streaming_client_plugins::negotiation::ViewerGrant::NavigationButtons
                )
        );
    }
    let mut scope = hooks[0].viewer_scope(state.clone(), &share.plan);
    scope.fixture(manager);
    hooks[0].connected(b"{}");
    let mut meta = FrameMeta {
        tags: [1, 1500, 1, 0],
        ..Default::default()
    };
    let blank = screen(&mut canvas, &mut drawing, &meta)?;
    let mut cursor = Cursor::for_input(swapped);
    assert_eq!(cursor.route(&state.navigation, true, None, Some(0x8010)), 0);
    let approval = if shared {
        "1 allow-controllers"
    } else {
        "1 allow"
    };
    poll_approved(&mut hooks[0], &mut scope, 1, "snapshot", approval)?;
    cursor.route(&state.navigation, true, None, Some(0));
    let mut pads = [None; 16];
    #[cfg(sdl_controllers)]
    let mut attached = if additional || swapped {
        use crate::{
            plugins::native::{Controllers, Factory},
            viewer::navigation::keyboard::Keyboard,
        };
        let (source, sample) = Factory::<Controllers>::virtual_menu_fixture(
            &root,
            true,
            swapped.then_some("Only Start+Y"),
        )?;
        let binding = keys[0].menu_keys(&source);
        let shortcut = if swapped {
            assert!(binding.is_none());
            None
        } else {
            let binding = binding.ok_or("no companion shortcut")?;
            assert!(binding.companion);
            let mut shortcut = Keyboard::new(binding);
            shortcut.approve(&state.navigation);
            Some(shortcut)
        };
        Some((source, sample, shortcut))
    } else {
        None
    };
    if additional || swapped {
        #[cfg(sdl_controllers)]
        {
            let (source, sample, shortcut) = attached.as_mut().unwrap();
            if swapped {
                // Only Start+Y disables the convenience gesture. A four-button
                // chord on the second gamepad still disconnects immediately.
                for buttons in [0, 0x330] {
                    let pad = sample(source, buttons)?;
                    assert_eq!(
                        crate::input::test_menu_report(pad, true, &mut cursor, &state, None, None,),
                        (buttons, buttons != 0, false)
                    );
                }
            }
            for buttons in [0, if swapped { 0x8010 } else { 0x330 }] {
                let pad = sample(source, buttons)?;
                assert_eq!(serde_json::to_value(pad)?["buttons"], buttons);
                assert_eq!(
                    crate::input::test_menu_report(
                        pad,
                        true,
                        &mut cursor,
                        &state,
                        None,
                        shortcut.as_mut()
                    ),
                    (0, false, false)
                );
                if let Some(shortcut) = shortcut {
                    assert!(shortcut.deliver(|_, _| panic!("hook events must stay with the hook")));
                }
            }
        }
    } else if translated {
        #[cfg(sdl_controllers)]
        {
            use crate::plugins::native::{Controllers, Factory};
            let (mut source, mut sample) =
                Factory::<Controllers>::virtual_menu_fixture(&root, false, None)?;
            let mut pulse = Default::default();
            let no_approval = Viewer::default();
            let mut denied = Cursor::default();
            for buttons in [0, 0x330, 0] {
                let pad = sample(&mut source, buttons)?;
                if buttons != 0 {
                    assert_eq!(serde_json::to_value(pad)?["buttons"], 0x8010);
                }
                let (forward, request) = crate::input::test_primary_pulse(&mut pulse, &source, pad);
                assert_eq!(forward, 0, "synthetic buttons escaped to gameplay");
                if buttons != 0 {
                    assert!(
                        request.is_some() && request == drawing.plugins.draws[0].overlay_image()
                    );
                }
                for (c, nav) in [
                    (&mut cursor, &state.navigation),
                    (&mut denied, &no_approval.navigation),
                ] {
                    assert_eq!(c.route_request(nav, true, None, Some(forward), request), 0);
                }
            }
        }
    } else if shared {
        // Open on a secondary controller, then navigate on the last slot.
        // The primary may be disconnected throughout the interaction.
        assert!(!captures);
        pads[1] = Some((0, 0));
        pads[15] = Some((0, 0));
        cursor.route_pads(&state.navigation, true, None, &pads, None);
        pads[1] = Some((0x8010, 0));
        let held = cursor.route_pads(&state.navigation, true, None, &pads, None);
        assert_eq!(held[1], 0x8010);
        assert!(!cursor.capture_all);
        pads[1] = Some((0, 0));
    } else if local {
        let image = drawing.plugins.draws[0].overlay_image();
        assert!(image.is_some());
        assert_eq!(
            cursor.route_request(&state.navigation, true, None, Some(0), image),
            0
        );
    } else if custom {
        // Entire tap between polls. Neither button is a semantic open event.
        for mask in [0x10, 0x30, 0] {
            assert_eq!(cursor.route(&state.navigation, true, None, Some(mask)), 0);
        }
    } else {
        assert_eq!(
            cursor.route(&state.navigation, true, None, Some(0x8010)),
            0x8010
        );
    }
    poll(&mut hooks[0], &mut scope, 50001, "snapshot")?;
    let start = Instant::now();
    let changed = loop {
        meta.tags[0] += 1;
        meta.tags[1] += 1500;
        let pixels = screen(&mut canvas, &mut drawing, &meta)?;
        if let Some(panel) = drawing.plugins.panels.first().filter(|p| p.focus) {
            assert!(panel.image.is_some());
            break pixels
                .as_chunks::<3>()
                .0
                .iter()
                .zip(blank.as_chunks::<3>().0.iter())
                .filter(|(a, b)| a != b)
                .count();
        }
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "menu failed to open"
        );
        poll(
            &mut hooks[0],
            &mut scope,
            50001 + u64::from(meta.tags[0]) * 50000,
            "snapshot",
        )?;
        thread::sleep(Duration::from_millis(20));
    };
    assert!(changed > 10000);
    let panel = drawing.plugins.panels.first();
    poll(&mut hooks[0], &mut scope, 5000000, "snapshot")?;
    let accept = if swapped { 0x2000 } else { 0x1000 };
    for button in [2, 2, accept, accept] {
        if shared {
            pads[15] = Some((0, 0));
            cursor.route_pads(&state.navigation, true, panel, &pads, None);
            assert!(cursor.capture_all && cursor.capture_pad);
            pads[15] = Some(if button == 2 {
                (0, -24000)
            } else {
                (button, 0)
            });
            cursor.route_pads(&state.navigation, true, panel, &pads, None);
            continue;
        }
        cursor.route(&state.navigation, true, panel, Some(0));
        assert_eq!(cursor.capture_pad, captures);
        assert_eq!(
            cursor.route(&state.navigation, true, panel, Some(button)),
            button
        );
    }
    assert!(!state.visible());
    poll(&mut hooks[0], &mut scope, 5050000, "snapshot")?;
    poll(&mut hooks[0], &mut scope, 5100000, "visibility")?;
    assert!(state.visible());
    meta.tags[0] += 1;
    let hidden = screen(&mut canvas, &mut drawing, &meta)?;
    assert_eq!(hidden, blank);
    assert!(drawing.plugins.panels.is_empty());
    scope.answer("revoke");
    cursor.route(&state.navigation, true, None, Some(0));
    assert!(!cursor.capture_pad);
    assert_eq!(cursor.route(&state.navigation, true, None, Some(0x8010)), 0);
    let shortcut = if translated {
        "Translated primary Start+Y pulse with no game buttons"
    } else if swapped {
        "Only Start+Y on a second virtual controller with swapped faces"
    } else if additional {
        "Second virtual controller Start+Select+L1+R1 and last controller stick"
    } else if shared {
        "Second controller Start+Y and last controller stick"
    } else if local {
        "Local request"
    } else if custom {
        "Start+Select"
    } else {
        "Start+Y"
    };
    let button = if swapped { "B" } else { "A" };
    eprintln!(
        "{shortcut} opened isolated menu ({changed} changed pixels), Down Down {button} {button} toggled visibility, panel closed and revocation suppressed reopening"
    );
    Ok(())
}

#[cfg(all(target_os = "linux", sdl_controllers))]
#[test]
#[ignore = "requires the isolated keyboard-only overlay package, GL 3.3 and no physical controllers"]
fn isolated_keyboard_menu_controller() -> Result<()> {
    use crate::plugins::native::{Controllers, Factory};
    let root = PathBuf::from(std::env::var("STREAMING_TEST_KEYBOARD_MENU_DIR")?).canonicalize()?;
    let sdl = sdl2::init()?;
    let video = sdl.video()?;
    let window = video
        .window("keyboard menu", W, H)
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
    let mut drawing = open(&canvas, &root)?;
    let mut meta = FrameMeta {
        tags: [1, 1500, 1, 0],
        ..Default::default()
    };
    Factory::<Controllers>::exercise_keyboard_menu(&root, (W, H), || {
        meta.tags[0] += 1;
        meta.tags[1] += 1500;
        let image = screen(&mut canvas, &mut drawing, &meta)?;
        let focused = drawing.plugins.panels.iter().find(|p| p.focus).cloned();
        Ok((image, focused))
    })
}
