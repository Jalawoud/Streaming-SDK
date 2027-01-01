//! Same-image comparison with deterministic decisions, and a separate test
//! with the real Qt bridge, private approval pipe and synthetic game.
use super::*;
use crate::{desktop::Panel, viewer::navigation::Cursor};
use serde_json::json;

fn build(root: &Path) -> Result<[u8; 32]> {
    let pkg = root.join("pilot/core-plugins");
    fs::create_dir_all(&pkg)?;
    for role in ["client-protocol", "session-hooks", "video-filter"] {
        let mut entry = json!({
            "id": format!("core.{role}.pilot"), "name":"Controller menu test",
            "version":"1.0.0", "contract":format!("{role}/1")
        });
        if role == "session-hooks" {
            entry["library"] = "core.video-filter.pilot".into();
        }
        fs::write(
            pkg.join(format!("{role}.pilot.json")),
            serde_json::to_vec(&entry)?,
        )?;
    }
    let grants = json!({"extensions":{"transport":{
        "poll_ms":50, "viewer":["stream.read","navigation.menu","stream.settings",
        "stream.reconnect","stream.disconnect","stream.end"]
    }}});
    fs::write(
        pkg.join("core.client-protocol.pilot.json"),
        serde_json::to_vec(&grants)?,
    )?;
    let image = pkg.join(format!(
        "core.video-filter.pilot.{}",
        std::env::consts::DLL_EXTENSION
    ));
    let mut cc = crate::fixture_compiler()?;
    cc.current_dir(env!("CARGO_MANIFEST_DIR")).args([
        "-std=c11",
        "-O2",
        "-Wall",
        "-Wextra",
        "-Werror",
        "-shared",
        "-I../client/include",
        "-I../client/examples/viewer",
        "native/tests/viewer_lifecycle.c",
    ]);
    if cfg!(windows) {
        cc.arg("-static-libgcc");
    } else {
        cc.arg("-fPIC");
    }
    assert!(cc.arg("-o").arg(&image).status()?.success());
    Ok(openssl::sha::sha256(&fs::read(image)?))
}

fn button(cursor: &mut Cursor, state: &Viewer, panel: Option<&Panel>, buttons: u32, capture: bool) {
    let mut route = |value| cursor.route(&state.navigation, true, panel, Some(value));
    assert_eq!(route(0), 0);
    assert_eq!(route(buttons), if capture { buttons } else { 0 });
    assert_eq!(route(0), 0);
}

// Approved session transitions close the playback pipe after commit. Its EOF
// can retire the hook before it consumes "applied". Observe actual closure
// and test the follow-up at the Qt endpoint, never infer it from a receipt.
fn wait_for_close(hook: &mut Hook, action: &str, stop: &AtomicBool) {
    assert_eq!(hook.poll(600000, action), 0);
    assert!(hook.scope.waiting());
    let start = Instant::now();
    while !stop.load(Ordering::Acquire) {
        if let Some((tag, reply)) = hook.scope.complete(&hook.stop) {
            hook.active
                .result(tag, reply.is_some(), reply.as_deref().unwrap_or_default());
        }
        assert!(start.elapsed() < TIMEOUT, "no approved {action} close");
        thread::sleep(Duration::from_millis(5));
    }
    assert!(!hook.scope.test_connected());
}

#[test]
#[ignore = "requires the paired client viewer_worker test and C11 compiler"]
fn qt_worker_session_commands() -> Result<()> {
    let case = std::env::var("STREAMING_VIEWER_TEST_CASE")?;
    let (op, decision) = case.split_once('-').ok_or("missing viewer test decision")?;
    let tmp = tempfile::tempdir()?;
    let digest = build(tmp.path())?;
    run(tmp.path(), digest, op, decision != "deny", Mode::Launcher)
}

#[test]
#[ignore = "requires SDK isolation and a C11 compiler"]
fn isolated_pilot_same_binary() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let digest = build(tmp.path())?;
    eprintln!("Pilot SHA256 {}", hex::encode(digest));
    for mode in [Mode::Native, Mode::Isolated] {
        run(tmp.path(), digest, "access", false, mode)?;
        for op in ["disconnect", "end", "reconnect"] {
            for approved in [false, true] {
                run(tmp.path(), digest, op, approved, mode)?;
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Native,
    Isolated,
    Launcher,
}

fn run(root: &Path, digest: [u8; 32], op: &str, approved: bool, mode: Mode) -> Result<()> {
    let read = op != "access";
    let sandbox = mode != Mode::Native;
    let (session, manager) = packages(root, [("pilot", true), ("meter", false)])?;
    let path = session.path().join(format!(
        "core-plugins/core.video-filter.pilot.{}",
        std::env::consts::DLL_EXTENSION
    ));
    assert_eq!(openssl::sha::sha256(&fs::read(path)?), digest);
    let state = Arc::new(Viewer::default());
    state.profile(
        20000,
        true,
        Some(crate::video::VrrSettings::parse("1,8ms,9950,120,500,1")?),
    );
    let mut filter = open::<VideoFilter>(
        &manager,
        Slot::VideoFilter,
        "core.video-filter.pilot",
        sandbox,
    )?;
    let admitted = super::super::super::image_digest(filter.module());
    assert_eq!(admitted, sandbox.then_some(digest));
    let stop = Arc::new(AtomicBool::new(false));
    let mut hook = if mode == Mode::Launcher {
        println!("\ntest-image pilot {}", hex::encode(digest));
        println!("live media connection started");
        crate::viewer::listen(stop.clone())?;
        Hook::playback(&manager, &state, "pilot")?
    } else {
        Hook::open(&manager, &state, "core.session-hooks.pilot", sandbox)?
    };
    let mut cursor = Cursor::default();
    button(&mut cursor, &state, None, 0x8010, false);
    if mode == Mode::Launcher {
        hook.reviewed(50000, "snapshot", read);
    } else {
        hook.step(50000, "snapshot", read);
        assert_eq!(hook.ticket, 1);
        eprintln!("Pilot {mode:?} stream.read and navigation.menu approved={read}");
    }
    let mut expected = vec![16; 64 * 16 * 3 / 2];
    assert_eq!(frame(&mut filter)?, expected);
    button(&mut cursor, &state, None, 0x8010, read);
    if !read {
        assert_eq!(hook.poll(100000, "snapshot"), 0);
        assert_eq!(frame(&mut filter)?, expected);
        println!("test-effects stream.read=deny navigation.menu=deny capture=0 pixels=blank");
        return Ok(());
    }
    assert!(hook.poll(100000, "snapshot") > 0);
    expected[..20].fill(205);
    expected[64] = 206;
    expected[128] = 207;
    expected[192] = 208;
    assert_eq!(frame(&mut filter)?, expected);
    // The test device supplies a synthetic topmost panel. Match its image to
    // the real admitted worker, and explicitly reject the wrong one first.
    let mut panel = Panel {
        name: ".pilot".into(),
        focus: true,
        image: Some([0; 32]),
        ..Default::default()
    };
    button(&mut cursor, &state, Some(&panel), 2, false);
    assert!(hook.poll(150000, "snapshot") > 0);
    assert_eq!(frame(&mut filter)?, expected);
    panel.image = admitted;
    let row = match op {
        "reconnect" => 0,
        "disconnect" => 1,
        "end" => 2,
        _ => panic!("bad session command"),
    };
    for n in 0..row {
        button(&mut cursor, &state, Some(&panel), 2, true);
        assert!(hook.poll(200000 + n as u64 * 50000, "snapshot") > 0);
        expected[192 + n] = 16;
        expected[193 + n] = 208;
        assert_eq!(frame(&mut filter)?, expected);
    }
    button(&mut cursor, &state, Some(&panel), 0x1000, true);
    assert!(hook.poll(500000, "snapshot") > 0);
    println!(
        "test-effects stream.read=allow kbps=20000 vsync=true vrr=true navigation.menu=allow wrong-image=ignored row={row}"
    );
    if mode != Mode::Launcher {
        hook.step(600000, op, approved);
        assert_eq!(hook.ticket, 2);
        assert_eq!(frame(&mut filter)?, expected);
        hook.scope.answer("revoke");
        button(&mut cursor, &state, Some(&panel), 2, false);
        assert_eq!(hook.poll(650000, "snapshot"), 0);
        assert_eq!(frame(&mut filter)?, vec![16; 64 * 16 * 3 / 2]);
        eprintln!("Pilot {mode:?} stream.{op} approved={approved} row={row} revoked=blank");
    } else if approved {
        wait_for_close(&mut hook, op, &stop);
        button(&mut cursor, &state, Some(&panel), 2, false);
        println!("test-effects stream.{op}=allow pipe=closed capture=0");
    } else {
        hook.reviewed(600000, op, false);
        assert!(!stop.load(Ordering::Acquire));
        assert!(hook.poll(650000, "snapshot") > 0);
        assert_eq!(frame(&mut filter)?, expected);
        println!("test-effects stream.{op}=deny pipe=live pixels=unchanged");
    }
    Ok(())
}
