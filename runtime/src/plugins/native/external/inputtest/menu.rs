//! Drive the original controller, keyboard and draw callbacks through
//! their normal proxies and compare the rendered menu before and after input.
use super::*;
use crate::{
    desktop::Panel,
    input::test_menu_report,
    viewer::{
        Viewer,
        navigation::{Cursor, keyboard::Keyboard},
    },
};
use std::{
    thread,
    time::{Duration, Instant},
};

#[test]
#[ignore = "requires a translating controller-source fixture and no physical gamepads"]
fn isolated_controller_shortcuts_without_a_menu() -> Result<()> {
    let root =
        std::path::PathBuf::from(std::env::var("STREAMING_TEST_MENU_DIR")?).canonicalize()?;
    for (choice, buttons, hold) in [
        ("Start+Select+L1+R1", 0x330, false),
        ("Start+Select", 0x30, false),
        ("Hold Start", 0x10, true),
        ("Hold Select", 0x20, true),
        ("Only Start+Y", 0x330, false),
    ] {
        let (mut source, mut sample) =
            Factory::<Controllers>::virtual_menu_fixture(&root, false, Some(choice))?;
        let digest = source.image_digest().ok_or("not isolated")?;
        let mut pulse = Default::default();
        let mut observe = |physical, reported: u32, forwarded, local: bool| -> Result<()> {
            let pad = sample(&mut source, physical)?;
            assert_eq!(serde_json::to_value(pad)?["buttons"], reported, "{choice}");
            assert_eq!(
                crate::input::test_primary_pulse(&mut pulse, &source, pad),
                (forwarded, local.then_some(digest)),
                "{choice}"
            );
            Ok(())
        };
        observe(0, 0, 0, false)?;
        observe(0x8010, 0x8010, 0x8010, false)?;
        observe(0, 0, 0, false)?;
        if choice == "Only Start+Y" {
            observe(buttons, buttons, buttons, false)?;
        } else {
            if hold {
                observe(buttons, 0, 0, false)?;
                thread::sleep(Duration::from_millis(780));
            }
            observe(buttons, 0x8010, 0, true)?;
            if buttons == 0x330 {
                thread::sleep(Duration::from_millis(1530));
                observe(buttons, buttons, buttons, false)?;
            }
        }
        eprintln!("verified isolated primary shortcut {choice} without a menu");
    }
    Ok(())
}

// Exercise the exact controller callback in a different worker from its
// keyboard and drawing companions. Never inspect or drive a physical pad.
impl Factory<Controllers> {
    pub(crate) fn virtual_menu_fixture(
        root: &Path,
        secondary: bool,
        shortcut: Option<&str>,
    ) -> Result<(
        Instance<Controllers>,
        impl FnMut(&mut Instance<Controllers>, u32) -> Result<Pad>,
    )> {
        let mut found = Slot::Controllers.arranged(root, &[])?.plugins;
        assert_eq!(found.len(), 1);
        if let Some(choice) = shortcut {
            let value = found[0]
                .config
                .get_mut("sandbox_shortcut")
                .ok_or("no shortcut setting")?;
            *value = serde_json::json!(choice);
        }
        // SAFETY: only the trusted isolated proxy enters this process.
        let factory = unsafe {
            abi::Factory::prepare_with(Slot::Controllers, found.pop().unwrap(), Some(isolated))?
        };
        let controller = Self(factory, PhantomData).controllers()?;
        // SAFETY: the controller owner holds SDL through the test.
        assert_eq!(unsafe { sys::SDL_NumJoysticks() }, 0);
        let first = secondary.then(|| VirtualPad::connect(false, Button::SDL_CONTROLLER_BUTTON_A));
        if let Some(pad) = &first {
            pad.press(Button::SDL_CONTROLLER_BUTTON_A, false);
        }
        let pad = VirtualPad::connect(true, Button::SDL_CONTROLLER_BUTTON_A);
        Ok((
            controller,
            move |source: &mut Instance<Controllers>, buttons| {
                unsafe extern "C" {
                    fn streaming_external_input_focus(enabled: i32);
                }
                use Button::*;
                for (mask, key) in [
                    (0x10, SDL_CONTROLLER_BUTTON_START),
                    (0x20, SDL_CONTROLLER_BUTTON_BACK),
                    (0x100, SDL_CONTROLLER_BUTTON_LEFTSHOULDER),
                    (0x200, SDL_CONTROLLER_BUTTON_RIGHTSHOULDER),
                    (0x1000, SDL_CONTROLLER_BUTTON_A),
                    (0x2000, SDL_CONTROLLER_BUTTON_B),
                    (0x8000, SDL_CONTROLLER_BUTTON_Y),
                    (2, SDL_CONTROLLER_BUTTON_DPAD_DOWN),
                ] {
                    pad.press(key, buttons & mask != 0);
                }
                // SAFETY: sample exactly one focused controller inspection.
                unsafe { streaming_external_input_focus(1) };
                let mut state = [Controller::default(); 16];
                let slot = usize::from(first.is_some());
                assert_eq!(source.controllers(&mut state)?, slot + 1);
                if slot == 1 {
                    assert_eq!(serde_json::to_value(state[0].state)?["buttons"], 0);
                    assert!(source.attached(1)?);
                }
                Ok(state[slot].state)
            },
        ))
    }

    pub(crate) fn exercise_keyboard_menu(
        root: &Path,
        size: (u32, u32),
        mut paint: impl FnMut() -> Result<(Vec<u8>, Option<Panel>)>,
    ) -> Result<()> {
        let mut keys = Factories::<Desktop>::isolated_fixture(Slot::Desktop, root)?.desktop()?;
        let (mut source, mut sample) =
            Factory::<Controllers>::virtual_menu_fixture(root, false, None)?;
        let binding = keys[0].menu_keys(&source).ok_or("no matched panel")?;
        let mut keyboard = Keyboard::new(binding);
        let state = Viewer::default();
        let mut cursor = Cursor::default();
        let (blank, panel) = paint()?;
        assert!(panel.is_none());
        // The unmodified isolated source still reports Disconnect. Before
        // approval the SDK preserves it, regardless of any loaded overlay.
        sample(&mut source, 0)?;
        let original = sample(&mut source, 0x330)?;
        assert_eq!(
            test_menu_report(original, false, &mut cursor, &state, None, None),
            (0x330, true, false)
        );
        keyboard.approve(&state.navigation);
        let started = Instant::now();
        let mut send = |buttons: u32, panel: Option<&Panel>| -> Result<_> {
            let pad = sample(&mut source, buttons)?;
            let report =
                test_menu_report(pad, false, &mut cursor, &state, panel, Some(&mut keyboard));
            assert!(
                !report.1,
                "unexpected disconnect at {:?} on {buttons:#x}, panel={panel:?}",
                started.elapsed()
            );
            assert_eq!(report.2, panel.is_some());
            assert!(keyboard.deliver(|suffix, action| {
                assert_eq!(suffix, keys[0].name());
                keys[0].menu_action(action, size)
            }));
            Ok(report.0)
        };
        let mut repaint = |visible: bool, previous: &[u8]| -> Result<(Vec<u8>, Option<Panel>)> {
            let start = Instant::now();
            loop {
                let (image, panel) = paint()?;
                if visible == panel.is_some() && image != previous {
                    return Ok((image, panel));
                }
                assert!(
                    start.elapsed() < Duration::from_secs(3),
                    "no visible transition"
                );
                thread::sleep(Duration::from_millis(10));
            }
        };
        assert_eq!(send(0, None)?, 0);
        assert_eq!(send(0x330, None)?, 0);
        let (open, focus) = repaint(true, &blank)?;
        let panel = focus.as_ref();
        assert_eq!(send(0x330, panel)?, 0);
        send(0, panel)?;
        send(2, panel)?;
        let (moved, _) = repaint(true, &open)?;
        let changes = open.iter().zip(&moved).filter(|(a, b)| a != b).count();
        assert!(changes > 100);
        send(0, panel)?;
        send(0x2000, panel)?;
        assert_eq!(repaint(false, &moved)?.0, blank);
        assert_eq!(send(0x2000, None)?, 0);
        send(0, None)?;
        assert_eq!(send(0x1000, None)?, 0x1000);
        eprintln!(
            "unapproved chord disconnected, approved virtual controller opened isolated menu, Down changed {changes} color bytes, Back closed it and game input resumed"
        );
        Ok(())
    }
}
