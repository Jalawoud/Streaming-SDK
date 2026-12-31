use super::*;
use crate::{
    control::Cancellation,
    plugins::native::Instance,
    viewer::{Scope, Viewer, navigation::Cursor},
};
use std::sync::Arc;
use streaming_client_plugins::{Manager, Paths, client_protocol::Protocol};

fn poll(hook: &mut Instance<Stream>, scope: &mut Scope, now: u64, expected: &str) -> Result<()> {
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
        scope.answer("1 allow");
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
    exercise_menu("STREAMING_TEST_MENU_DIR", false, false)
}

#[test]
#[ignore = "requires the optional isolated menu fixture and GL 3.3"]
fn isolated_viewer_menu_local_request() -> Result<()> {
    exercise_menu("STREAMING_TEST_MENU_DIR", false, true)
}

#[test]
#[ignore = "requires an isolated menu configured for Start+Select and both navigation extensions"]
fn isolated_viewer_menu_shortcut() -> Result<()> {
    exercise_menu("STREAMING_TEST_MENU_SHORTCUT_DIR", true, false)
}

fn exercise_menu(variable: &str, custom: bool, local: bool) -> Result<()> {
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
    let mut cursor = Cursor::default();
    assert_eq!(cursor.route(&state.navigation, true, None, Some(0x8010)), 0);
    poll(&mut hooks[0], &mut scope, 1, "snapshot")?;
    cursor.route(&state.navigation, true, None, Some(0));
    if local {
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
    for button in [2, 2, 0x1000, 0x1000] {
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
    let shortcut = if local {
        "Local request"
    } else if custom {
        "Start+Select"
    } else {
        "Start+Y"
    };
    eprintln!(
        "{shortcut} opened isolated menu ({changed} changed pixels), Down Down A A toggled visibility, panel closed and revocation suppressed reopening"
    );
    Ok(())
}
