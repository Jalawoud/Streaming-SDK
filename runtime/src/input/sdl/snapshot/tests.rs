use super::*;
use std::{path::Path, process::Command, time::Instant};

mod controls;
mod cooperation;
mod legacy;

fn library(id: &str) -> String {
    format!("{id}.{}", std::env::consts::DLL_EXTENSION)
}
fn compiler() -> Command {
    let mut tool = Command::new(if cfg!(windows) { "gcc" } else { "cc" });
    if !cfg!(windows) {
        tool.arg("-fPIC");
    }
    tool
}

fn build() -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir()?;
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../client/examples/controllers");
    let result = compiler()
        .current_dir(&dir)
        .args([
            "-std=c11",
            "-shared",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-pedantic",
            "-I../../include",
            "assist.c",
            "-o",
        ])
        .arg(root.path().join(library("core.controller-source.assist")))
        .status()?;
    assert!(result.success());
    let manifest = "controller-source.assist.json";
    std::fs::copy(
        dir.join(manifest),
        root.path().join("controller-source.json"),
    )?;
    Ok(root)
}

fn mapper(root: &Path, isolated: bool) -> Result<Instance<Controllers>> {
    let factory = if isolated {
        Factory::<Controllers>::isolated_fixture(root)?
    } else {
        Factory::<Controllers>::fixture(root)?
    };
    factory.controllers()
}

fn fixtures() -> [PadSnapshot; 2] {
    let mut pads = [PadSnapshot::default(); 2];
    for (slot, p) in pads.iter_mut().enumerate() {
        p.token = 11 + slot as u32;
        p.slot = slot as u8;
        p.family = 2;
        p.buttons = 0x2000;
        p.lt = 222;
        p.capabilities = POWER | TOUCH | ACCEL | 32 | MOTORS;
        p.battery_state = 2;
        p.battery_percent = if slot == 0 { 61 } else { 7 };
        p.fingers = [1, 0];
        p.motion = 3;
        p.contact[0][0] = [0.8, 0.0, 0.6];
        p.sensor = [[0.0, 9.81, 0.0], [3.0, 1.5, 0.0]];
    }
    pads
}

fn exercise(m: &mut Instance<Controllers>) -> Result<()> {
    let pads = fixtures();
    let mut out = [Pad::default(); 2];
    m.map_pads(&pads, &mut out)?;
    for p in out {
        assert_eq!((p.buttons, p.lt, p.rx, p.ry), (0x3000, 222, 192, 384));
    }
    assert!(m.feedback_at(11, 0, 1, [1, 2], 0));
    assert!(!m.feedback_at(12, 1, 1, [1, 2], 0));
    assert!(!m.feedback_at(12, 0, 1, [1, 2], 0));
    assert!(m.feedback_at(12, 1, 1, [0, 0], 0));
    m.map_pads(&[], &mut [])?;
    assert!(!m.feedback_at(11, 0, 1, [1, 2], 0));
    Ok(())
}

#[test]
fn native_snapshot_mapping_reads_two_independent_devices() -> Result<()> {
    let root = build()?;
    exercise(&mut mapper(root.path(), false)?)
}

#[test]
#[ignore = "requires SDK User isolation, C compiler and an exclusive test process"]
fn isolated_snapshot_async_scope_revocation_and_worker_recovery() -> Result<()> {
    let root = build()?;
    let storage = tempfile::tempdir()?;
    let profile = Profile::test_layout(&[], &[])?;
    profile.write(storage.path())?;
    let live = Lease::at(storage.path().to_owned(), &profile)?;
    let mut source = Mapper::open(
        Factory::<Controllers>::isolated_fixture(root.path())?,
        Some(live),
    )?;
    let mut scope = Scope {
        approved: 3,
        focused: true,
        ..Default::default()
    };
    scope.tokens[..2].copy_from_slice(&[11, 12]);
    source.scope(scope)?;
    let mut batch = [PadSnapshot::default(); LIMIT];
    batch[..2].copy_from_slice(&fixtures());
    source.propose(Action::new(0, 11, 1, [1, 2], 0));
    source.propose(Action::new(1, 12, 1, [1, 2], 0));
    let mut accepted = false;
    let until = Instant::now() + std::time::Duration::from_secs(2);
    while !accepted {
        assert!(Instant::now() < until, "no valid decision");
        source.scope(scope)?;
        source.submit(batch, 2);
        for decision in source.decisions().into_iter().flatten() {
            assert_eq!(decision.slot, 0); // second player's battery veto
            accepted = true;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    source.measure(batch);
    source.propose(Action::new(0, 11, 1, [3, 4], 0));
    source.submit(batch, 2);
    source.scope(Scope::default())?;
    assert!(source.decisions().iter().all(Option::is_none));
    source.scope(scope)?;
    assert_eq!(source.submit(batch, 2), [Pad::default(); LIMIT]);
    Profile::test_layout(&[], &[])?.write(storage.path())?;
    source.submit(batch, 2);
    let until = Instant::now() + std::time::Duration::from_secs(3);
    loop {
        if let Err(error) = source.scope(scope) {
            assert!(error.to_string().contains("approval changed"), "{error}");
            break;
        }
        assert!(Instant::now() < until, "stale approval remained active");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    drop(source);

    // This separate fixture exits only its own sandbox process during map.
    // A fresh activation of the healthy provider must still work.
    let failing = tempfile::tempdir()?;
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../client/examples/controllers");
    std::fs::write(
        failing.path().join("exit.c"),
        r#"
        #define streaming_get_media_v1 base_provider
        #include "assist.c"
        #undef streaming_get_media_v1
        static int32_t quit_worker(void *ctx, const StreamingPadSnapshotV1 *p,
                                   StreamingPadV1 *out, uint32_t count) {
            _Exit(27);
        }
        STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
            static StreamingPadSnapshotSourceV1 copy;
            copy = *(const StreamingPadSnapshotSourceV1 *)base_provider();
            copy.map = quit_worker;
            return &copy.base;
        }
    "#,
    )?;
    std::fs::copy(
        root.path().join("controller-source.json"),
        failing.path().join("controller-source.json"),
    )?;
    let status = compiler()
        .current_dir(dir)
        .args(["-std=c11", "-shared", "-I.", "-I../../include"])
        .arg(failing.path().join("exit.c"))
        .arg("-o")
        .arg(
            failing
                .path()
                .join(library("core.controller-source.assist")),
        )
        .status()?;
    assert!(status.success());
    let mut crashed = mapper(failing.path(), true)?;
    assert!(
        crashed
            .map_pads(&fixtures(), &mut [Pad::default(); 2])
            .is_err()
    );
    drop(crashed);
    exercise(&mut mapper(root.path(), true)?)
}

#[test]
#[ignore = "requires SDK User isolation, C compiler and no physical pads"]
fn isolated_legacy_pad_surfaces_attributes_battery_and_no_unapproved_payload() -> Result<()> {
    use crate::plugins::native::{Controller, extra::Effect};
    let root = tempfile::tempdir()?;
    std::fs::write(root.path().join("controller-source.json"),
        br#"{"id":"core.controller-source.test","name":"Pads","contract":"controller-source/1","version":"1.0.0"}"#)?;
    let status = compiler()
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "-std=c11",
            "-shared",
            "-I../client/include",
            "-DLEVEL=3",
            "../abi/src/native/media/pads/fixture.c",
            "-o",
        ])
        .arg(root.path().join(library("core.controller-source.test")))
        .status()?;
    assert!(status.success());
    #[cfg(windows)]
    if crate::plugins::external::headless() {
        // This worker deliberately has no SDL imports. Verify both the
        // dispatcher and the fixture before expecting a legacy rejection.
        let supported = build()?;
        exercise(&mut mapper(supported.path(), true)?)?;
        let mut native = mapper(root.path(), false)?;
        let mut pads = [Controller::default(); LIMIT];
        assert_eq!(native.controllers(&mut pads)?, 3);
        assert_eq!(native.battery_at(1)?, Some((2, 77)));
        drop(native);
        let error = Factory::<Controllers>::isolated_fixture(root.path())
            .err()
            .expect("a headless worker cannot provide an SDL controller mirror");
        assert!(
            error
                .to_string()
                .contains("isolated media preflight failed"),
            "{error}"
        );
        println!("headless worker rejected legacy SDL controller polling at inspection");
        return Ok(());
    }
    let _sdl = virtual_only()?;
    assert_eq!(
        unsafe { sys::SDL_NumJoysticks() },
        0,
        "use an exclusive SDL session"
    );
    let mut source = mapper(root.path(), true)?;
    assert!(source.module().extensions.extra.payload.is_some());
    source.feedback(&Effect {
        kind: 1,
        low: 7,
        high: 8,
        ..Default::default()
    });
    source.feedback(&Effect {
        kind: 4,
        data: vec![3; 4096],
        ..Default::default()
    });
    let mut out = [Controller::default(); LIMIT];
    assert_eq!(source.controllers(&mut out)?, 3);
    assert!(source.attached(1)?);
    assert_eq!(source.battery_at(1)?, Some((2, 77)));
    assert_eq!(source.details()?.unwrap().buttons, 1 << 1);
    assert_eq!(source.surface()?.unwrap().contact[0][0], 0.75);
    let mut attributes = [0; 76];
    source.attributes(0, &mut attributes)?;
    assert_eq!(attributes[75], 13);
    Ok(())
}

#[test]
#[ignore = "requires SDK User isolation, C compiler and an exclusive test process"]
fn isolated_snapshot_mapping_native_parity_and_generation_cutoff() -> Result<()> {
    let root = build()?;
    let mut native = mapper(root.path(), false)?;
    let mut isolated = mapper(root.path(), true)?;
    let bytes = std::fs::read(root.path().join(library("core.controller-source.assist")))?;
    assert_eq!(isolated.image_digest(), Some(openssl::sha::sha256(&bytes)));
    assert!(native.image_digest().is_none());
    exercise(&mut native)?;
    exercise(&mut isolated)?;
    let inputs: [PadSnapshot; 16] = std::array::from_fn(|i| PadSnapshot {
        slot: i as u8,
        token: i as u32 + 1,
        ..fixtures()[i % 2]
    });
    for count in [1, 2, 16] {
        for (mode, ref mut source) in [("native", &mut native), ("isolated", &mut isolated)] {
            let mut mapped = [Pad::default(); 16];
            let mut timings = Vec::with_capacity(1000);
            #[cfg(target_os = "linux")]
            let cpu = thread_ns();
            for pass in 0..1020 {
                let start = Instant::now();
                source.map_pads(&inputs[..count], &mut mapped[..count])?;
                let elapsed = start.elapsed().as_nanos();
                assert_eq!(mapped[count - 1].rx, 192);
                if pass >= 20 {
                    timings.push(elapsed);
                }
            }
            timings.sort_unstable();
            #[cfg(target_os = "linux")]
            println!(
                "controller caller mode={mode} n={count} iterations=1020 cpu_ns={}",
                thread_ns().saturating_sub(cpu)
            );
            println!(
                "controller map mode={mode} n={count} samples=1000 p50_ns={} p95_ns={} p99_ns={}",
                timings[499], timings[949], timings[989]
            );
        }
    }
    crate::plugins::authority::rotate();
    assert!(
        isolated
            .map_pads(&inputs, &mut [Pad::default(); 16])
            .is_err()
    );
    let mut replacement = mapper(root.path(), true)?;
    assert!(!replacement.feedback_at(11, 0, 1, [1, 2], 0));
    exercise(&mut replacement)
}

#[cfg(target_os = "linux")]
fn thread_ns() -> u64 {
    let mut stamp = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: one valid timespec for the calling thread's CPU clock.
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut stamp) },
        0
    );
    stamp.tv_sec as u64 * 1_000_000_000 + stamp.tv_nsec as u64
}

fn virtual_only() -> Result<Pads> {
    // Disable physical drivers before SDL initialization and refuse any
    // unexpected devices. Never send a pulse to hardware in a fixture.
    for hint in [
        c"SDL_JOYSTICK_HIDAPI",
        c"SDL_JOYSTICK_RAWINPUT",
        c"SDL_XINPUT_ENABLED",
        c"SDL_DIRECTINPUT_ENABLED",
        c"SDL_JOYSTICK_DIRECTINPUT",
        c"SDL_JOYSTICK_WGI",
        c"SDL_JOYSTICK_GAMEINPUT",
        c"SDL_WINDOWS_GAMEINPUT",
    ] {
        // SAFETY: static hint names and values for this dedicated fixture process.
        unsafe {
            sys::SDL_SetHintWithPriority(
                hint.as_ptr(),
                c"0".as_ptr(),
                sys::SDL_HintPriority::SDL_HINT_OVERRIDE,
            );
        }
    }
    Ok(Pads::open()?)
}

type VirtualCall = unsafe extern "C" fn(u32, u32) -> u32;

struct Virtual {
    library: *mut std::ffi::c_void,
    call: VirtualCall,
}

impl Virtual {
    fn open(root: &Path) -> Result<Self> {
        let library = root.join(library("virtual"));
        let compiled = compiler()
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args([
                "-std=c11",
                "-shared",
                "-Wall",
                "-Wextra",
                "-Werror",
                "src/input/sdl/snapshot/virtual.c",
                "-lSDL3",
                "-o",
            ])
            .arg(&library)
            .status()?;
        assert!(compiled.success());
        let filename = std::ffi::CString::new(library.as_os_str().as_encoded_bytes())?;
        // SAFETY: this test-only shim was compiled above from the local source
        // and lives longer than the virtual controllers it creates.
        unsafe {
            let library = sys::SDL_LoadObject(filename.as_ptr());
            assert!(!library.is_null());
            let symbol = sys::SDL_LoadFunction(library, c"virtual_pad".as_ptr());
            assert!(!symbol.is_null());
            let call = std::mem::transmute::<*mut std::ffi::c_void, VirtualCall>(symbol);
            Ok(Self { library, call })
        }
    }
    fn send(&self, pad: u32, action: u32) -> u32 {
        assert!(pad < 2);
        // SAFETY: the shim owns exactly two virtual device records.
        unsafe { (self.call)(pad, action) }
    }
}

impl Drop for Virtual {
    fn drop(&mut self) {
        self.send(0, 0);
        self.send(1, 0);
        // SAFETY: all attached callbacks have been removed.
        unsafe { sys::SDL_UnloadObject(self.library) }
    }
}

unsafe extern "C" {
    fn ml_controller_light(pad: u16, r: u8, g: u8, b: u8);
    fn ml_motors(pad: u16, lo: u16, hi: u16);
    fn ml_triggers(pad: u16, lo: u16, hi: u16);
    fn ml_motion_rate(pad: u16, kind: u8, rate: u16);
}

#[test]
#[ignore = "requires SDK User isolation, SDL2-compat, SDL3 development files and no physical pads"]
fn isolated_snapshot_local_motors_preserve_remote_priority() -> Result<()> {
    let root = build()?;
    let image = root.path().join(library("core.controller-source.assist"));
    let digest = openssl::sha::sha256(&std::fs::read(&image)?);
    let _sdl = virtual_only()?;
    // SAFETY: in this exclusive SDL session all joysticks must be virtual.
    assert_eq!(unsafe { sys::SDL_NumJoysticks() }, 0);
    let temp = tempfile::tempdir()?;
    let devices = Virtual::open(temp.path())?;
    assert_eq!(devices.send(0, 1), 1);
    assert_eq!(devices.send(1, 1), 1);
    for isolated in [false, true] {
        // The same mapper accepts local feedback only for its live first
        // token. The second synthetic pad has a low battery and vetoes it.
        {
            let mut instance = mapper(root.path(), isolated)?;
            instance.map_pads(&fixtures(), &mut [Pad::default(); 2])?;
            assert!(instance.feedback_at(11, 0, 5, [431, 1909], 200));
            assert!(!instance.feedback_at(12, 1, 5, [431, 1909], 200));
            assert!(!instance.feedback_at(12, 0, 5, [431, 1909], 200));
        }
        let factory = if isolated {
            Factory::<Controllers>::isolated_fixture(root.path())?
        } else {
            Factory::<Controllers>::fixture(root.path())?
        };
        let mut owner = Broker::open(None, Some(factory))?;
        owner.read(true, true)?;
        // Model explicit telemetry approval at the trusted fixture boundary.
        owner.slots[0].as_mut().unwrap().telemetry = true;
        let wait = |owner: &mut Broker, lo: u32, hi: u32| -> Result<()> {
            let until = Instant::now() + std::time::Duration::from_secs(1);
            loop {
                let (state, _) = owner.read(true, true)?;
                assert_eq!(devices.send(1, 4), 0);
                if state.primary.is_some_and(|p| p.buttons == 0x1000)
                    && devices.send(0, 4) == ((lo << 16) | hi)
                {
                    return Ok(());
                }
                assert!(Instant::now() < until, "missing motor callback {lo}/{hi}");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        };
        wait(&mut owner, 0, 0)?;
        // Amaterasu encodes 0x5502 as a little-endian slot and three
        // color bytes. Check the extended decoder and the stock callback.
        use crate::session::extended::input::test_lightbar_packet;
        test_lightbar_packet(&[0, 0, 12, 34, 56]);
        test_lightbar_packet(&[0, 0, 9, 9]);
        test_lightbar_packet(&[16, 0, 9, 9, 9]);
        unsafe { ml_controller_light(1, 65, 43, 21) };
        owner.read(true, true)?;
        assert_eq!(devices.send(0, 13), 0x0c2238);
        assert_eq!(devices.send(1, 13), 0x412b15);
        // Clear between modes so a cached value cannot satisfy both.
        test_lightbar_packet(&[0, 0, 0, 0, 0]);
        test_lightbar_packet(&[1, 0, 0, 0, 0]);
        owner.read(true, true)?;
        assert_eq!(devices.send(0, 13), 0);
        assert_eq!(devices.send(1, 13), 0);
        println!("controller RGB isolated={isolated} extended=0c2238 stock=412b15 reset=0,0");
        owner.local([431, 1909], 200);
        wait(&mut owner, 431, 1909)?;
        assert!(owner.slots[0].unwrap().local);
        // SAFETY: the broker checked every attachment is virtual immediately
        // before this host transport callback. No native handles are exposed.
        unsafe { ml_motors(0, 777, 333) };
        wait(&mut owner, 777, 333)?;
        assert!(!owner.slots[0].unwrap().local);
        // A local request must leave the active host effect untouched.
        owner.local([18, 22], 200);
        owner.read(true, true)?;
        assert_eq!(devices.send(0, 4), (777 << 16) | 333);
        assert_eq!(devices.send(1, 4), 0);
        owner.read(false, false)?;
        assert_eq!(devices.send(0, 4), 0);
        assert_eq!(openssl::sha::sha256(&std::fs::read(&image)?), digest);
        println!(
            "controller local isolated={isolated} low_battery=veto local=431/1909 remote=777/333 other=0 unfocused=0 sha256={}",
            hex::encode(digest)
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires SDK User isolation, SDL2-compat, SDL3 development files and no physical pads"]
fn isolated_snapshot_two_touch_surfaces() -> Result<()> {
    let root = tempfile::tempdir()?;
    let file = root.path().join(library("core.controller-source.dual"));
    let compiled = compiler()
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "-std=c11",
            "-shared",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-pedantic",
            "-I../client/include",
            "src/input/sdl/snapshot/dual.c",
            "-o",
        ])
        .arg(&file)
        .status()?;
    assert!(compiled.success());
    std::fs::write(root.path().join("controller-source.json"),
        br#"{"id":"core.controller-source.dual","name":"Dual","contract":"controller-source/1","version":"1.0.0"}"#)?;
    let digest = openssl::sha::sha256(&std::fs::read(&file)?);
    let _sdl = virtual_only()?;
    // SAFETY: only this process creates devices after SDL initialization.
    assert_eq!(unsafe { sys::SDL_NumJoysticks() }, 0);
    let temp = tempfile::tempdir()?;
    let devices = Virtual::open(temp.path())?;
    assert_eq!(devices.send(0, 8), 1);
    for isolated in [false, true] {
        let factory = if isolated {
            Factory::<Controllers>::isolated_fixture(root.path())?
        } else {
            Factory::<Controllers>::fixture(root.path())?
        };
        let mut owner = Broker::open(None, Some(factory))?;
        let sample = |owner: &mut Broker, expected: u32| -> Result<Sample> {
            let until = Instant::now() + std::time::Duration::from_secs(1);
            loop {
                let (state, _) = owner.read(true, true)?;
                let buttons = state.primary.map(|p| p.buttons);
                if buttons == Some(expected) {
                    return Ok(state);
                }
                assert!(
                    Instant::now() < until,
                    "wanted {expected:#x}, received {buttons:?}"
                );
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        };
        sample(&mut owner, 0x1000)?;
        assert_eq!(devices.send(0, 2), 1);
        assert_eq!(devices.send(0, 9), 1);
        let down = sample(&mut owner, 0x1000)?;
        let left = down.touchpad.expect("expected first surface");
        let right = down.second.expect("expected second surface");
        assert_eq!(left.device, right.device);
        assert_eq!(left.fingers[0].unwrap().pressure, 0.625);
        assert_eq!(right.fingers[1].unwrap().pressure, 0.5);
        if isolated {
            let controls = crate::viewer::controls::Controls::default();
            let revoked = Arc::new(std::sync::atomic::AtomicBool::new(false));
            controls.publish_devices(&owner.devices);
            controls.test_device("device 1 share", &revoked);
            sample(&mut owner, 0xd000)?;
            let binding = owner.slots[0].unwrap();
            assert!(binding.temporary && !binding.telemetry);
            controls.test_device("device 1 stop", &revoked);
            sample(&mut owner, 0x1000)?;
            controls.test_device("device 1 share", &revoked);
            sample(&mut owner, 0xd000)?;
            revoked.store(true, std::sync::atomic::Ordering::Release);
            sample(&mut owner, 0x1000)?;
            assert!(!owner.slots[0].unwrap().shares_samples());
        }
        // Anonymous virtual devices have no stored permission. Grant this
        // one test attachment at the trusted delivery boundary only.
        owner.slots[0].as_mut().unwrap().telemetry = true;
        sample(&mut owner, 0xd000)?;
        owner.slots[0].as_mut().unwrap().telemetry = false;
        sample(&mut owner, 0x1000)?;
        owner.slots[0].as_mut().unwrap().telemetry = true;
        sample(&mut owner, 0xd000)?;
        assert_eq!(devices.send(0, 7), 1);
        let right_only = sample(&mut owner, 0x9000)?;
        assert!(right_only.touchpad.unwrap().fingers[0].is_none());
        assert!(right_only.second.unwrap().fingers[1].is_some());
        assert_eq!(devices.send(0, 10), 1);
        let up = sample(&mut owner, 0x1000)?;
        assert!(up.second.unwrap().fingers[1].is_none());
        assert_eq!(openssl::sha::sha256(&std::fs::read(&file)?), digest);
        println!(
            "controller dual isolated={isolated} buttons=1000,d000,1000,d000,9000,1000 sha256={}",
            hex::encode(digest)
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires SDK User isolation, SDL2-compat, SDL3 development files and no physical pads"]
fn isolated_snapshot_two_identical_sdl_controllers_and_hotplug() -> Result<()> {
    let root = build()?;
    let _sdl = virtual_only()?;
    assert_eq!(
        unsafe { sys::SDL_NumJoysticks() },
        0,
        "use an exclusive SDL session"
    );
    let temp = tempfile::tempdir()?;
    let devices = Virtual::open(temp.path())?;
    assert_eq!(devices.send(0, 1), 1);
    assert_eq!(devices.send(1, 1), 1);
    // SAFETY: SDL has initialized and only this process adds virtual pads.
    unsafe {
        sys::SDL_GameControllerUpdate();
        assert_eq!(sys::SDL_NumJoysticks(), 2);
        for index in 0..2 {
            assert!(sys::SDL_JoystickIsVirtual(index) == sys::SDL_bool::SDL_TRUE);
        }
    }
    let open = |profile| {
        Broker::open(
            profile,
            Some(Factory::<Controllers>::isolated_fixture(root.path())?),
        )
    };
    let mut broker = open(None)?;
    let read = |broker: &mut Broker| -> Result<Sample> {
        let until = Instant::now() + std::time::Duration::from_millis(500);
        loop {
            let (sample, _) = broker.read(true, true)?;
            if sample.primary.is_some_and(|pad| pad.buttons != 0) {
                return Ok(sample);
            }
            assert!(
                Instant::now() < until,
                "mapper did not produce a live primary"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    };
    let sample = read(&mut broker)?;
    #[cfg(target_os = "linux")]
    assert!(
        broker
            .pads
            .controllers
            .iter()
            .all(|pad| !pad.pointer.requested()),
        "an external mapper cannot claim a pointer"
    );
    assert_eq!(sample.primary.unwrap().buttons, 0x1000);
    assert_eq!(sample.dualsense, 3);
    let second = sample.additional[0].unwrap();
    assert_eq!((second.family, second.state.buttons), (2, 0x2000));
    assert_ne!(sample.feedback.caps & RGB, 0);
    assert_ne!(second.snapshot.unwrap().capabilities & RGB, 0);
    let token = second.snapshot.unwrap().token;
    assert_ne!(sample.feedback.details.unwrap().device, token);
    let hardware = {
        let _lock = JoystickLock::acquire();
        for pad in &broker.pads.controllers {
            let stick = unsafe { sys::SDL_GameControllerGetJoystick(pad.handle.as_ptr()) };
            assert!(super::super::power::sample(pad.id, stick.cast()).is_some());
        }
        broker
            .pads
            .controllers
            .iter()
            .map(|p| Hardware::read(p.handle))
            .collect::<Vec<_>>()
    };
    let swapped = Profile::test_layout(&hardware, &[(1, true), (0, true)])?;
    let hidden = Profile::test_layout(&hardware, &[(1, true), (0, false)])?;

    // Route the real transport callbacks to player two only. Reporting an
    // unsupported device or axis must not affect the primary.
    unsafe {
        ml_motion_rate(1, 1, 250);
        ml_motion_rate(1, 2, 250);
        ml_motion_rate(0, 3, 250);
        ml_controller_light(1, 11, 22, 33);
        ml_controller_light(16, 255, 255, 255);
        ml_motors(1, 123, 456);
        ml_triggers(1, 333, 777);
        ml_motors(16, 9, 9);
    }
    read(&mut broker)?;
    assert_eq!(devices.send(1, 13), 0x0b1621);
    assert_eq!(devices.send(0, 13), 0);
    assert_eq!(devices.send(1, 4), (123 << 16) | 456);
    assert_eq!(devices.send(1, 5), (333 << 16) | 777);
    assert_eq!(devices.send(1, 6), 1);
    for axis in 4..=6 {
        assert_eq!(devices.send(0, axis), 0);
    }
    assert_eq!(devices.send(1, 2), 1);
    assert_eq!(devices.send(1, 3), 1);
    std::thread::sleep(std::time::Duration::from_millis(7));
    let second = read(&mut broker)?.additional[0].unwrap();
    let reading = second.snapshot.unwrap();
    assert_eq!(reading.fingers, [1, 0]);
    assert_eq!(reading.contact[0][0], [0.75, 0.25, 0.625]);
    assert_eq!(reading.motion, 3);
    assert!((reading.sensor[1][0] - 0.25f32.to_degrees()).abs() < 0.01);
    assert!((reading.sensor[0][1] - 9.81).abs() < 0.01);
    // Anonymous virtual controllers never acquire persistent sensor grants.
    // Trusted transport still sees its sample, but the mapper sees only B.
    assert_eq!(
        (second.state.buttons, second.state.rx, second.state.ry),
        (0x2000, 0, 0)
    );
    // Model an approved attachment explicitly at the trusted delivery seam.
    // The same SDK mapper now sees the actual SDL touch and gyro readings.
    broker.slots[1].as_mut().unwrap().telemetry = true;
    let approved = read(&mut broker)?.additional[0].unwrap();
    assert_eq!(approved.state.buttons, 0x3000);
    assert_eq!(approved.state.rx, (-0.50f32.to_degrees() * 128.0) as i16);
    assert_eq!(approved.state.ry, (0.25f32.to_degrees() * 128.0) as i16);
    broker.slots[1].as_mut().unwrap().telemetry = false;
    assert_eq!(
        read(&mut broker)?.additional[0].unwrap().state.buttons,
        0x2000
    );
    broker.read(false, false)?;
    for axis in 4..=6 {
        assert_eq!(devices.send(1, axis), 0);
    }
    unsafe {
        ml_motors(1, 99, 100);
        ml_controller_light(1, 4, 5, 6);
    }
    read(&mut broker)?;
    assert_eq!(devices.send(1, 13), 0x0b1621);
    assert_eq!(devices.send(1, 4), 0);
    unsafe {
        ml_motors(1, 888, 777);
        ml_controller_light(1, 6, 5, 4);
    }
    assert_eq!(devices.send(1, 0), 1);
    assert!(read(&mut broker)?.additional[0].is_none());
    assert_eq!(devices.send(1, 1), 1);
    let reattached = read(&mut broker)?.additional[0].unwrap();
    assert_ne!(reattached.snapshot.unwrap().token, token);
    assert_eq!(devices.send(1, 13), 0);
    assert_eq!(devices.send(1, 4), 0);
    assert_eq!(devices.send(0, 4), 0);
    drop(broker);

    let mut broker = open(Some(swapped))?;
    let reordered = read(&mut broker)?;
    assert_eq!(reordered.primary.unwrap().buttons, 0x2000);
    assert_eq!(reordered.additional[0].unwrap().state.buttons, 0x1000);
    drop(broker);
    let mut broker = open(Some(hidden))?;
    let visible = read(&mut broker)?;
    assert_eq!(visible.primary.unwrap().buttons, 0x2000);
    assert!(visible.additional.iter().all(Option::is_none));
    unsafe {
        ml_motors(0, 17, 29);
        ml_controller_light(0, 9, 8, 7);
    }
    read(&mut broker)?;
    assert_eq!(devices.send(1, 13), 0x090807);
    assert_eq!(devices.send(0, 13), 0);
    println!("controller RGB matched visible attachments, ignored background and stale output");
    assert_eq!(devices.send(0, 4), 0);
    assert_eq!(devices.send(1, 4), (17 << 16) | 29);
    drop(broker);
    assert_eq!(devices.send(1, 4), 0);
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires SDL2-compat, SDL3 development files and no physical pads"]
fn isolated_snapshot_pointer_tracks_only_the_visible_focused_primary() -> Result<()> {
    let _sdl = virtual_only()?;
    assert_eq!(unsafe { sys::SDL_NumJoysticks() }, 0);
    let temp = tempfile::tempdir()?;
    let devices = Virtual::open(temp.path())?;
    for index in 0..2 {
        assert_eq!(devices.send(index, 1), 1);
        assert_eq!(devices.send(index, 2), 1);
    }
    let claims = |pads: &Pads| {
        pads.controllers
            .iter()
            .map(|p| p.pointer.requested())
            .collect::<Vec<_>>()
    };
    let mut local = Pads::open()?;
    let (sample, _) = local.viewer_read(true)?;
    assert!(sample.touchpad.unwrap().fingers[0].is_some());
    assert_eq!(claims(&local), [true, false]);
    local.viewer_read(false)?;
    assert_eq!(claims(&local), [false, false]);
    let hardware = {
        let _lock = JoystickLock::acquire();
        local
            .controllers
            .iter()
            .map(|p| Hardware::read(p.handle))
            .collect::<Vec<_>>()
    };
    drop(local);

    // The profile makes device two player one and hides the other pad.
    let profile = Profile::test_layout(&hardware, &[(1, true), (0, false)])?;
    let mut broker = Broker::open(Some(profile), None)?;
    let (sample, _) = broker.read(true, true)?;
    assert!(sample.touchpad.unwrap().fingers[0].is_some());
    assert_eq!(sample.primary.unwrap().buttons, 0x2000);
    assert_eq!(claims(&broker.pads), [false, true]);
    assert_eq!(sample.dualsense, 1); // Only the visible pad in its assigned slot.
    broker.read(true, false)?; // background forwarding is not focus
    assert_eq!(claims(&broker.pads), [false, false]);
    broker.read(true, true)?;
    assert_eq!(claims(&broker.pads), [false, true]);
    broker.read(false, true)?;
    assert_eq!(claims(&broker.pads), [false, false]);
    broker.read(true, true)?;
    assert_eq!(devices.send(1, 0), 1);
    broker.read(true, true)?;
    assert_eq!(claims(&broker.pads), [false]);
    Ok(())
}
