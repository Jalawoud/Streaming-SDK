//! Approved C and Rust profiles. These use the normal signed adapter and
//! broker, with generated streams and an in-memory application provider.
use super::*;
use crate::moonlight::application::launch_with_hooks;
use std::sync::atomic::AtomicBool;
use streaming_host_sdk::{
    application::{ApplicationExit, ApplicationProvider, LaunchRequest},
    lifecycle::ResourceReuse,
};
use streaming_portable_session::{bindings::Host, stream};

const C: Library = Library {
    variable: "VIBESHINE_TEST_PROFILE_C",
    operation: "signals",
};
const RUST: Library = Library {
    variable: "VIBESHINE_TEST_PROFILE_RUST",
    operation: "profile",
};

fn reference(library: Library) -> Host {
    Host::load_trusted(trusted_fixture(&plugin_path(library.variable))).unwrap()
}

fn fulfilled<T>(reply: bindings::Reply<T>) -> T {
    let reply = reply.unwrap();
    assert_eq!(reply.outcome, bindings::Outcome::Fulfilled);
    reply.value
}

fn status(host: &mut Host, interface: &str, major: u32, operation: &str) -> Vec<u8> {
    let mut output = [0; 17];
    let request = Request::new(interface, major, operation, &[]);
    let size = fulfilled(host.invoke(request, &mut output));
    output[..size].to_vec()
}

fn play(f: &Fixture, flags: u8, retained: Option<u64>) -> (Bindings, Watch) {
    let mut video = config();
    video.hdr_requested = flags & 2 != 0;
    video.haptics_pcm = flags & 16 != 0;
    let mut options = settings();
    options.audio = flags & 4 != 0;
    options.controller = flags & 8 != 0;
    let result = f.pairing.extensions.begin(
        video,
        &options,
        1,
        retained,
        Instant::now() + Duration::from_secs(2),
    );
    expect(f, PRIMARY, &[flags, 1]);
    result
}

fn pcm(level: i16) -> GamepadFeedback {
    let mut bytes = Box::new([0; streaming_host_sdk::stream::GAMEPAD_HAPTICS_BYTES]);
    for frame in bytes.as_chunks_mut::<4>().0 {
        frame[..2].copy_from_slice(&level.to_le_bytes());
        frame[2..].copy_from_slice(&(-level).to_le_bytes());
    }
    GamepadFeedback {
        pad: 3,
        effect: GamepadEffect::HapticsPcm(bytes),
    }
}

fn check_plan(native: &mut Host, active: &Bindings, flags: u8) {
    let bound = active.bound.as_ref().unwrap();
    let plan = &bound.plan;
    let expected = fulfilled(native.prepare(&stream(&bound.info)));
    assert_eq!(plan.invert_left_y, Some(flags & 8 != 0));
    assert_eq!(plan.invert_left_y, expected.invert_left_y);
    assert_eq!(plan.rumble_percent, expected.rumble_percent);
    assert_eq!(active.prefer_encoder(), (flags & 2 != 0).then_some("hdr10"));
    assert_eq!(active.prefer_encoder(), expected.prefer_encoder.as_deref());
    let haptics = (flags & 16 != 0).then_some(if flags & 4 == 0 { 80 } else { 60 });
    assert_eq!(plan.haptics_percent, haptics);
    assert_eq!(plan.haptics_percent, expected.haptics_percent);
    assert_eq!(status(native, PRIMARY, 1, C.operation), [flags]);

    let (pad, effects) = route(active, state(45, 55, 99), vec![rumble(1000), pcm(1000)]);
    let InputEvent::GamepadState {
        left_y, right_y, ..
    } = pad
    else {
        panic!("expected a gamepad report");
    };
    assert_eq!(left_y, if flags & 8 != 0 { -4097 } else { 4097 });
    assert_eq!(right_y, 99);
    let (motor, sample) = if flags & 8 == 0 {
        // An inactive controller suppresses the entire transformation.
        (1000, 1000)
    } else {
        (
            if flags & 1 != 0 { 650 } else { 900 },
            i16::from(haptics.unwrap_or(100)) * 10,
        )
    };
    assert_eq!(effects, [rumble(motor), pcm(sample)]);
}

#[test]
#[ignore = "requires reviewed profile libraries and the signed session adapter"]
fn signed_portable_profiles_flags_and_input() {
    let f = fixture_with(Some(ALL), None, C, RUST);
    let mut native = reference(C);
    for flags in [0, 2, 4, 8, 16, 20, 24] {
        let (active, watch) = play(&f, flags, None);
        check_plan(&mut native, &active, flags);
        drop(watch);
        expect(&f, PRIMARY, &[flags, 1, 5]);
        assert_eq!(observe(&active), observe(&Bindings::default()));
    }
    let (active, mut watch) = play(&f, 28, None);
    check_plan(&mut native, &active, 28);
    watch.activate();
    watch.connected();
    watch.pause();
    expect(&f, PRIMARY, &[28, 1, 2, 3, 4]);
    let (again, resumed) = play(&f, 31, watch.session_id());
    watch.reattach();
    check_plan(&mut native, &again, 31);
    drop(resumed);
    expect(&f, PRIMARY, &[31, 1, 5]);
    println!(
        "Signed C flags 0,2,4,8,16,20,24,28,31 matched native. Left Y 4097 to -4097, PCM ±1000 to ±800 and ±600, rumble 900 to 650 on resume."
    );
}

// The real launch owner performs cleanup and classifies a missing status
// separately from either an unsuccessful application exit or launch failure.
struct Application {
    exit: Option<ApplicationExit>,
    missing_status: bool,
}

impl ApplicationProvider for Application {
    fn launch(
        &mut self,
        _: &LaunchRequest,
        _: &ProviderContext,
        decision: &mut Decision,
    ) -> ProviderResult<()> {
        if self.exit.is_none() {
            return Err(std::io::Error::other("synthetic launch refused").into());
        }
        decision.fulfill(Ok(()))
    }

    fn poll_exit(&mut self, decision: &mut Decision) -> ProviderResult<Option<ApplicationExit>> {
        if std::mem::take(&mut self.missing_status) {
            return Err(std::io::Error::other("synthetic status unavailable").into());
        }
        decision.fulfill(Ok(self.exit))
    }

    fn cleanup(&mut self) -> CleanupResult {
        Ok(())
    }
}

#[test]
#[ignore = "requires reviewed profile libraries and the signed session adapter"]
fn signed_portable_profiles_application_and_abort() {
    let f = fixture_with(Some(ALL), None, C, RUST);
    let mut native = reference(C);
    for (exit, expected) in [
        (None, &[28, 1, 7, 9, 13, 5][..]),
        (
            Some(ApplicationExit::Success),
            &[28, 1, 7, 8, 2, 3, 11, 13, 6],
        ),
        (
            Some(ApplicationExit::Unsuccessful),
            &[28, 1, 7, 8, 2, 3, 10, 12, 13, 6],
        ),
    ] {
        let (active, mut watch) = play(&f, 28, None);
        let descriptor = stream(&active.bound.as_ref().unwrap().info);
        fulfilled(native.prepare(&descriptor));
        let outcome = launch_with_hooks(
            Application {
                exit,
                missing_status: exit == Some(ApplicationExit::Unsuccessful),
            },
            LaunchRequest::new(1, Arc::new(AtomicBool::new(false))),
            Logger::new(|_| Ok(())),
            ResourceReuse::Independent,
            Duration::from_secs(2),
            active,
        );
        if let Some(exit) = exit {
            let mut app = outcome.unwrap();
            expect(&f, PRIMARY, &[28, 1, 7, 8]);
            watch.activate();
            watch.connected();
            expect(&f, PRIMARY, &[28, 1, 7, 8, 2, 3]);
            let deadline = Instant::now() + Duration::from_secs(6);
            loop {
                if let Some(observed) = app.poll_exit() {
                    assert_eq!(observed, exit);
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "missing application exit {exit:?}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            drop(app);
        } else {
            assert!(outcome.is_err());
        }
        expect(&f, PRIMARY, &expected[..expected.len() - 1]);
        drop(watch);
        for &code in &expected[1..] {
            fulfilled(native.event(&descriptor, u32::from(code).try_into().unwrap()));
        }
        assert_eq!(status(&mut native, PRIMARY, 1, C.operation), expected);
        expect(&f, PRIMARY, expected);
        println!("Signed C application record matched native {exit:?} {expected:?}");
    }
}

#[test]
#[ignore = "requires reviewed profile libraries and the signed session adapter"]
fn signed_portable_profiles_rust_optional_import() {
    let mut native = reference(RUST);
    for approved in [false, true] {
        let grants = if approved {
            &[
                "portable.prepare",
                "portable.event",
                "portable.invoke",
                C.operation,
            ][..]
        } else {
            ALL
        };
        let f = fixture_with(Some(ALL), Some(grants), C, RUST);
        let (active, mut watch) = play(&f, 28, None);
        let descriptor = stream(&active.bound.as_ref().unwrap().info);
        let direct = fulfilled(native.prepare(&descriptor));
        assert_eq!(direct.invert_right_y, Some(true));
        assert_eq!(direct.stick_deadzone, None);
        fulfilled(native.event(&descriptor, bindings::Phase::Preparing));
        assert_eq!(status(&mut native, PEER, 2, RUST.operation), [1, 253]);
        let primary = RefCell::new(reference(C));
        fulfilled(primary.borrow_mut().prepare(&descriptor));
        let service =
            |request: Request<'_>, out: &mut [u8]| primary.borrow_mut().invoke(request, out);
        let linked = fulfilled(native.prepare_with(&descriptor, &service));
        fulfilled(native.event_with(&descriptor, bindings::Phase::Preparing, &service));
        assert_eq!(linked.stick_deadzone, Some(4096));
        assert_eq!(status(&mut native, PEER, 2, RUST.operation), [1, 28]);
        let expected = if approved { linked } else { direct };
        let actual = &active.bound.as_ref().unwrap().plan;
        assert_eq!(actual.invert_right_y, expected.invert_right_y);
        assert_eq!(actual.stick_deadzone, expected.stick_deadzone);

        let remote = if approved { 28 } else { 254 };
        expect(&f, PEER, &[1, remote]);
        watch.activate();
        watch.connected();
        expect(&f, PEER, &[3, remote]);
        let (pad, _) = route(&active, state(32, 42, 8192), vec![]);
        let InputEvent::GamepadState {
            left_x,
            right_x,
            right_y,
            ..
        } = pad
        else {
            panic!("expected a gamepad report");
        };
        assert_eq!((left_x, right_x), if approved { (0, 0) } else { (32, 42) });
        assert_eq!(right_y, -8192);
        println!(
            "Signed Rust service approved={approved} status=[3,{remote}], generated axes {left_x},{right_x},{right_y}."
        );
    }
}
