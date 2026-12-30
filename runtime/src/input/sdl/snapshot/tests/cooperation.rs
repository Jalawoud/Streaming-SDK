//! One independently selected session hook, with and without an optional
//! controller mapper. The only hardware endpoints are two virtual joysticks.
use super::*;
use crate::{
    control::Cancellation,
    plugins::{native::Stream, packaged::Slot},
    video::{Mode, Profile as VideoProfile},
    viewer::{Scope as ViewerScope, Viewer},
};
use serde_json::{Value, json};
use std::{fs, sync::Arc, time::Duration};
use streaming_client_plugins::{Manager, Paths, client_protocol::Protocol};

mod qt;

const ID: &str = "core.session-hooks.trim";

fn package(root: &Path) -> Result<Arc<Manager>> {
    let folder = root.join("core-plugins");
    fs::create_dir(&folder)?;
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../client/examples/controllers/trim");
    for name in [
        "session-hooks.trim.json",
        "client-protocol.trim.json",
        "core.client-protocol.trim.json",
    ] {
        fs::copy(source.join(name), folder.join(name))?;
    }
    assert!(
        compiler()
            .current_dir(source)
            .args([
                "-I../../../include",
                "-std=c11",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-shared",
                "trim.c",
                "-o"
            ])
            .arg(folder.join(library(ID)))
            .status()?
            .success()
    );
    Ok(Arc::new(Manager::new(
        "test.controller",
        "1.0.0",
        Paths {
            private_data: Some(root.to_owned()),
            bundled_plugins: Some(folder),
        },
    )?))
}

struct Hook {
    plugin: Instance<Stream>,
    scope: ViewerScope,
    stop: Arc<Cancellation>,
}

impl Hook {
    fn open(manager: &Arc<Manager>, viewer: &Arc<Viewer>, isolated: bool) -> Result<Self> {
        let mut hook = Self::connect(manager, viewer, isolated)?;
        hook.scope.fixture(manager.clone());
        Ok(hook)
    }

    fn connect(manager: &Arc<Manager>, viewer: &Arc<Viewer>, isolated: bool) -> Result<Self> {
        let share = Protocol::select(&mut manager.preferences())?.share(ID);
        assert!(share.plan.private_viewer());
        let mut selected = manager
            .preferences()
            .arrange(Slot::SessionHooks)?
            .plugins
            .into_iter()
            .find(|s| s.provider.id() == ID)
            .ok_or("missing Trim")?;
        selected.provider.private_hook = share.plan.private_viewer();
        let mut plugin = if isolated {
            Instance::<Stream>::isolated_fixture(selected, Mode::default(), VideoProfile::H264)?
        } else {
            Instance::<Stream>::start(selected, Mode::default(), VideoProfile::H264)?
        };
        let stop = Arc::new(Cancellation::default());
        let scope = plugin
            .viewer_scope(viewer.clone(), &share.plan)
            .until(stop.clone());
        plugin.connected(b"{}");
        Ok(Self {
            plugin,
            scope,
            stop,
        })
    }

    fn request(&mut self, step: u64, expected: Value) -> Option<Vec<u8>> {
        let (tx, _rx) = std::sync::mpsc::sync_channel(1);
        let mut returned = None;
        let mut seen = false;
        self.plugin.poll(
            step * 100_000,
            &mut [0; 1024],
            &tx,
            |_, _| panic!("no network route"),
            |_| panic!("no connected call"),
            |tag, bytes| {
                seen = true;
                assert_eq!(serde_json::from_slice::<Value>(bytes)?, expected);
                let result = self.scope.request(&self.stop, tag, bytes)?;
                returned = result.clone();
                Ok(result)
            },
        );
        assert_eq!(seen, !expected.is_null());
        returned
    }

    fn poll(&mut self, step: u64, expected: Value, prompt: Option<&str>) -> Option<Value> {
        let mut returned = self.request(step, expected);
        assert_eq!(self.scope.waiting(), prompt.is_some());
        if let Some(answer) = prompt {
            self.scope.answer(answer);
            let (tag, body) = self.scope.complete(&self.stop).expect("viewer approval");
            self.plugin
                .result(tag, body.is_some(), body.as_deref().unwrap_or_default());
            returned = body;
        }
        returned.map(|bytes| serde_json::from_slice(&bytes).unwrap())
    }
}

fn read(broker: &mut Broker, expected_lx: i16) -> Result<()> {
    read_with_second(broker, expected_lx, -3277)
}

fn read_with_second(broker: &mut Broker, expected_lx: i16, expected_second_lx: i16) -> Result<()> {
    let start = Instant::now();
    loop {
        let (sample, _) = broker.read(true, true)?;
        let first = sample.primary.expect("visible primary");
        let second = sample.additional[0].expect("visible twin").state;
        if first.buttons != 0 && first.lx == expected_lx {
            assert_eq!((first.buttons, first.rx), (0x1000, 16384));
            assert_eq!(
                (second.buttons, second.lx, second.rx),
                (0x2000, expected_second_lx, -24576)
            );
            return Ok(());
        }
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "missing mapped state {first:?}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
#[ignore = "run exclusively with SDL virtual devices and a C11 compiler"]
fn virtual_second_player_controls_keep_player_one_unchanged() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let manager = package(temp.path())?;
    let _sdl = virtual_only()?;
    assert_eq!(unsafe { sys::SDL_NumJoysticks() }, 0);
    let devices = controls::twins();
    let viewer = Arc::new(Viewer::default());
    let mut owner = Broker::open(None, None)?;
    let mut hook = Hook::open(&manager, &viewer, false)?;
    assert_eq!(
        hook.poll(1, json!({"op":"snapshot"}), Some("1 allow")),
        Some(json!({"version":1}))
    );
    owner.refresh_controls(&viewer.controllers);
    read(&mut owner, 1638)?;
    hook.scope.request(
        &hook.stop,
        20,
        br#"{"op":"player","player":2,"observe":true,"deadzone":11,"rumble":40}"#,
    )?;
    assert!(hook.scope.waiting());
    hook.scope.answer("2 allow");
    let (tag, body) = hook.scope.complete(&hook.stop).expect("player approval");
    assert_eq!(tag, 20);
    assert_eq!(
        serde_json::from_slice::<Value>(body.as_deref().ok_or("player denied")?)?,
        json!({"version":1,"accepted":true})
    );
    unsafe {
        ml_motors(0, 1000, 2000);
        ml_motors(1, 1000, 2000);
    }
    let start = Instant::now();
    loop {
        let (sample, _) = owner.read(true, true)?;
        if let (Some(first), Some(second)) = (sample.primary, sample.additional[0])
            && first.buttons == 0x1000
            && second.state.buttons == 0x2000
            && first.lx == 1638
            && second.state.lx == 0
        {
            assert_eq!(devices[0].motors(), (1000 << 16) | 2000);
            assert_eq!(devices[1].motors(), (400 << 16) | 800);
            println!("test-player-effects trim p1=1638/1000/2000 p2=0/400/800");
            return Ok(());
        }
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "missing player-specific controls"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
#[ignore = "run with SDL virtual devices only, a C11 compiler and real SDK User isolation"]
fn isolated_snapshot_optional_controller_hooks() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let manager = package(temp.path())?;
    let image = temp.path().join("core-plugins").join(library(ID));
    let digest = openssl::sha::sha256(&fs::read(&image)?);
    let _sdl = virtual_only()?;
    // SAFETY: virtual_only disables physical backends. Broker::read also
    // checks the complete live topology before processing any pending effect.
    assert_eq!(unsafe { sys::SDL_NumJoysticks() }, 0);
    let devices = controls::twins();
    let assist = build()?;
    if std::env::var_os("STREAMING_CONTROLLER_REVIEW").is_some() {
        // A separate Tsuki Qt test starts this exclusive libtest child.
        // Never substitute local decisions while launcher review is required.
        return qt::run(&manager, &devices, assist.path(), digest);
    }
    let snapshot = json!({"op":"snapshot"});
    for isolated in [false, true] {
        for with_mapper in [false, true] {
            let viewer = Arc::new(Viewer::default());
            let source = if !with_mapper {
                None
            } else if isolated {
                Some(Factory::<Controllers>::isolated_fixture(assist.path())?)
            } else {
                Some(Factory::<Controllers>::fixture(assist.path())?)
            };
            let mut owner = Broker::open(None, source)?;
            // Without the hook, both players retain their full stick ranges.
            read(&mut owner, 1638)?;
            let mut denied = Hook::open(&manager, &viewer, isolated)?;
            assert_eq!(denied.poll(1, snapshot.clone(), Some("1 deny")), None);
            denied.poll(2, Value::Null, None);
            drop(denied);
            let mut hook = Hook::open(&manager, &viewer, isolated)?;
            assert_eq!(
                hook.poll(1, snapshot.clone(), Some("1 allow")),
                Some(json!({"version":1}))
            );
            owner.refresh_controls(&viewer.controllers);
            read(&mut owner, 1638)?;
            // Focus loss erases an unread sample even when background input
            // is enabled. No transform is installed while awaiting approval.
            owner.read(true, false)?;
            assert_eq!(
                hook.poll(2, snapshot.clone(), None),
                Some(json!({"version":1}))
            );
            read(&mut owner, 1638)?;
            assert_eq!(
                hook.poll(3, snapshot.clone(), None),
                Some(json!({"version":1,
                "controller":{"left":5,"right":50}}))
            );
            let plan = json!({"op":"controller","deadzone":10,"rumble":40});
            assert_eq!(
                hook.poll(4, plan, Some("2 allow")),
                Some(json!({"version":1,"accepted":true}))
            );
            read(&mut owner, 0)?;
            // SAFETY: copied scalar requests only for the two virtual pads.
            unsafe {
                ml_motors(0, 1000, 2000);
                ml_motors(1, 1000, 2000);
                ml_triggers(0, 500, 0);
            }
            read(&mut owner, 0)?;
            assert_eq!(devices[0].motors(), (400 << 16) | 800);
            assert_eq!(devices[0].triggers(), 200 << 16);
            assert_eq!(devices[1].motors(), (1000 << 16) | 2000);
            hook.poll(5, Value::Null, None);
            hook.scope.answer("revoke");
            // A queued delivery cannot continue through the retired plan.
            unsafe {
                ml_motors(0, 1000, 2000);
            }
            read(&mut owner, 1638)?;
            assert_eq!(devices[0].motors(), (1000 << 16) | 2000);
            assert_eq!(digest, openssl::sha::sha256(&fs::read(&image)?));
            println!(
                "controller hook isolated={isolated} mapper={with_mapper} left=5 right=50 deadzone=10 lx=1638/0/1638 motors=400/800 trigger=200/0 other=1000/2000 revoked=1000/2000"
            );
        }
    }
    println!("controller hook sha256={}", hex::encode(digest));
    Ok(())
}

#[cfg(sdl_controllers)]
#[test]
#[ignore = "run exclusively with SDL virtual devices, a C11 compiler and SDK User isolation"]
fn isolated_snapshot_standard_controller_hook() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let manager = package(temp.path())?;
    let _sdl = virtual_only()?;
    // SAFETY: no existing joysticks and physical backends disabled.
    assert_eq!(unsafe { sys::SDL_NumJoysticks() }, 0);
    let devices = [controls::stock()];
    for isolated in [false, true] {
        let viewer = Arc::new(Viewer::default());
        let mut hook = Hook::open(&manager, &viewer, isolated)?;
        let snapshot = json!({"op":"snapshot"});
        let mut pads = Pads::open()?;
        assert_eq!(
            hook.poll(1, snapshot.clone(), Some("1 allow")),
            Some(json!({"version":1}))
        );
        pads.controls.refresh(&viewer.controllers);
        let mut read = |sticks| -> Result<()> {
            let start = Instant::now();
            loop {
                let (sample, _) = pads.viewer_read(true)?;
                if !pads.updating()
                    && let Some(first) = sample.primary
                {
                    assert_eq!((first.lx, first.rx), (sticks, 16384));
                    // SAFETY: refuse any selection except the one attached
                    // virtual controller, before touching feedback routing.
                    unsafe {
                        assert_eq!(sys::SDL_NumJoysticks(), 1);
                        assert!(sys::SDL_JoystickIsVirtual(0) == sys::SDL_bool::SDL_TRUE);
                        assert_eq!(pads.selected, Some(sys::SDL_JoystickGetDeviceInstanceID(0)));
                    }
                    let percent = pads.controls.rumble();
                    pads.feedback_scaled(percent);
                    return Ok(());
                }
                assert!(
                    start.elapsed() < Duration::from_secs(2),
                    "missing stock controls"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        read(1638)?;
        assert_eq!(
            hook.poll(2, snapshot, None),
            Some(json!({"version":1,
            "controller":{"left":5,"right":50}}))
        );
        let plan = json!({"op":"controller","deadzone":10,"rumble":40});
        assert_eq!(
            hook.poll(3, plan, Some("2 allow")),
            Some(json!({"version":1,"accepted":true}))
        );
        // SAFETY: route copied values to the test mailbox. The SDL owner
        // above verifies the exact virtual selection before applying them.
        unsafe {
            ml_motors(0, 1000, 2000);
            ml_triggers(0, 0, 700);
        }
        read(0)?;
        assert_eq!(devices[0].motors(), (400 << 16) | 800);
        assert_eq!(devices[0].triggers(), 280);
        hook.stop.stop();
        unsafe { ml_motors(0, 1000, 2000) };
        read(1638)?;
        assert_eq!(devices[0].motors(), (1000 << 16) | 2000);
        println!(
            "controller stock isolated={isolated} left=5 right=50 lx=1638/0/1638 motors=400/800 triggers=0/280 retired=1000/2000"
        );
    }
    Ok(())
}
