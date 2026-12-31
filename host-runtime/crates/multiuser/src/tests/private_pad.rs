use super::*;
use crate::private::{Channel, Model};
use std::{thread, time::Instant};
use streaming_host_sdk::lifecycle::ProviderScope;
use streaming_host_sdk::stream::{GamepadMode, GamepadPreference};

#[derive(Default)]
struct Pad {
    open: AtomicU64,
    fail_reset: AtomicBool,
    last: Mutex<[u8; 12]>,
    rumble: AtomicU64,
    seen: AtomicU64,
}
struct Owner(Arc<Pad>);
impl Drop for Owner {
    fn drop(&mut self) {
        self.0.open.fetch_sub(1, Ordering::SeqCst);
    }
}
impl Channel for Owner {
    fn publish(&self, data: &[u8; 12]) -> Result<(), Fault> {
        *self.0.last.lock().unwrap() = *data;
        self.0.seen.fetch_or(data[1] as u64, Ordering::SeqCst);
        Ok(())
    }
    fn reset(&self) -> Result<(), Fault> {
        if self.0.fail_reset.swap(false, Ordering::SeqCst) {
            return Err("Simulated failed neutral report".into());
        }
        self.publish(&[0; 12])
    }
    fn motors(&self) -> Result<[u16; 2], Fault> {
        Ok([self.0.rumble.load(Ordering::SeqCst) as u16, 0])
    }
}
fn seat() -> (PrivatePads, Arc<Pad>) {
    let pad = Arc::new(Pad::default());
    let x = pad.clone();
    (
        PrivatePads::new(move || {
            x.open.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(Owner(x.clone())))
        }),
        pad,
    )
}
fn reader(pads: PrivatePads, info: StreamInfo) -> InputLayer {
    InputLayer::start_with_context(Logger::stderr(MODULE_ID), move |ctx| {
        let mut input = InputHooks::default();
        let mut feedback = FeedbackHooks::default();
        pads.input(&info, &ctx, &mut input, &mut feedback);
        Ok(feedback.wrap(input.wrap(Desktop(None))))
    })
    .unwrap()
}
fn until(mut f: impl FnMut() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(start.elapsed() < TIMEOUT);
        thread::sleep(Duration::from_millis(3))
    }
}
#[test]
fn player_one_reserved_before_launch_and_retained_neutral_for_resume() {
    let (a, x) = seat();
    let (b, y) = seat();
    let mut scope = ProviderScope::new(Logger::stderr(MODULE_ID));
    a.preparation().application(&STREAM, &scope.context());
    assert_eq!(x.open.load(Ordering::SeqCst), 1);
    let console = reader(b, STREAM);
    let game = reader(a.clone(), STREAM);
    console.submit(state(0x4000, 1)).unwrap().wait().unwrap();
    game.submit(state(0x1000, 1)).unwrap().wait().unwrap();
    until(|| x.last.lock().unwrap()[1] == 16 && y.last.lock().unwrap()[1] == 64);
    let mut other = state(0x2000, 3);
    if let InputEvent::GamepadState { pad, .. } = &mut other {
        *pad = 1
    }
    game.submit(other).unwrap().wait().unwrap();
    x.rumble.store(199, Ordering::SeqCst);
    until(|| {
        game.poll_feedback().unwrap().wait().unwrap()
            == [GamepadFeedback {
                pad: 0,
                effect: GamepadEffect::Rumble { low: 199, high: 0 },
            }]
    });
    assert!(console.poll_feedback().unwrap().wait().unwrap().is_empty());
    assert_eq!(x.last.lock().unwrap()[1], 16);
    assert_eq!(x.open.load(Ordering::SeqCst), 1);
    drop(game);
    until(|| *x.last.lock().unwrap() == [0; 12]);
    assert_eq!(y.last.lock().unwrap()[1], 64);
    // Feedback written during pause does not belong to the next stream.
    x.rumble.store(201, Ordering::SeqCst);
    let resumed = reader(
        a.clone(),
        StreamInfo {
            resuming: true,
            generation: 99,
            ..STREAM
        },
    );
    resumed.submit(state(0x2000, 1)).unwrap().wait().unwrap();
    until(|| x.last.lock().unwrap()[1] == 32);
    assert!(resumed.poll_feedback().unwrap().wait().unwrap().is_empty());
    x.rumble.store(202, Ordering::SeqCst);
    assert_eq!(
        resumed.poll_feedback().unwrap().wait().unwrap(),
        [GamepadFeedback {
            pad: 0,
            effect: GamepadEffect::Rumble { low: 202, high: 0 },
        }]
    );
    drop(resumed);
    scope.finish_with(|| Ok(()));
    until(|| x.open.load(Ordering::SeqCst) == 0);
    drop(console);
    until(|| y.open.load(Ordering::SeqCst) == 0);
}
#[test]
fn disabled_grants_skip_binding_and_failed_launch_releases_only_its_pad() {
    let (a, x) = seat();
    let mut scope = ProviderScope::new(Logger::stderr(MODULE_ID));
    let app = a.preparation();
    app.application(
        &StreamInfo {
            controller: false,
            ..STREAM
        },
        &scope.context(),
    );
    assert_eq!(x.open.load(Ordering::SeqCst), 0);
    app.application(&STREAM, &scope.context());
    assert_eq!(x.open.load(Ordering::SeqCst), 1);
    let mut conflict = ProviderScope::new(Logger::stderr(MODULE_ID));
    app.application(
        &StreamInfo {
            session_id: 44,
            ..STREAM
        },
        &conflict.context(),
    );
    scope.finish_with(|| Ok(()));
    assert_eq!(x.open.load(Ordering::SeqCst), 0);
    app.application(
        &StreamInfo {
            session_id: 44,
            ..STREAM
        },
        &conflict.context(),
    );
    assert_eq!(x.open.load(Ordering::SeqCst), 1);
    conflict.finish_with(|| Ok(()));
    assert_eq!(x.open.load(Ordering::SeqCst), 0);
}

#[test]
fn private_resume_waits_for_previous_input_cleanup() {
    let (pads, pad) = seat();
    let mut scope = ProviderScope::new(Logger::stderr(MODULE_ID));
    pads.preparation().application(&STREAM, &scope.context());
    let old = reader(pads.clone(), STREAM);
    old.submit(state(0x2000, 1)).unwrap().wait().unwrap();
    until(|| pad.last.lock().unwrap()[1] == 32);
    let new = reader(
        pads,
        StreamInfo {
            generation: 24,
            resuming: true,
            ..STREAM
        },
    );
    new.submit(state(0x1000, 1)).unwrap().wait().unwrap();
    thread::sleep(Duration::from_millis(50));
    assert_eq!(pad.last.lock().unwrap()[1], 32);
    drop(old);
    until(|| pad.last.lock().unwrap()[1] == 16);
    assert_eq!(pad.open.load(Ordering::SeqCst), 1);
    drop(new);
    scope.finish_with(|| Ok(()));
}

#[test]
fn private_tap_during_attachment_publishes_both_edges() {
    let pad = Arc::new(Pad::default());
    let target = pad.clone();
    let (release, wait) = mpsc::channel();
    let wait = Mutex::new(wait);
    let pads = PrivatePads::new(move || {
        wait.lock().unwrap().recv_timeout(TIMEOUT).unwrap();
        target.open.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Owner(target.clone())))
    });
    let game = reader(pads, STREAM);
    for button in [0x1000, 0] {
        game.submit(state(button, 1)).unwrap().wait().unwrap();
    }
    release.send(()).unwrap();
    until(|| pad.seen.load(Ordering::SeqCst) == 16 && pad.last.lock().unwrap()[1] == 0);
}

#[test]
fn failed_private_reset_reopens_on_resume_without_replaying_old_input() {
    let pad = Arc::new(Pad::default());
    let target = pad.clone();
    let (tx, rx) = mpsc::channel();
    let pads = PrivatePads::with_preference(move |hint| {
        tx.send(Model::select(hint, Model::Xbox)).unwrap();
        target.open.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Owner(target.clone())))
    });
    let mut scope = ProviderScope::new(Logger::stderr(MODULE_ID));
    let hint = GamepadPreference {
        mode: GamepadMode::Auto,
        family: Some(GamepadFamily::PlayStation),
    };
    pads.preparation()
        .application(&STREAM, &scope.context().with_gamepad(hint));
    assert_eq!(rx.recv_timeout(TIMEOUT).unwrap(), Model::DualShock);
    let old = reader(pads.clone(), STREAM);
    old.submit(state(0x2000, 1)).unwrap().wait().unwrap();
    until(|| pad.last.lock().unwrap()[1] == 32);
    pad.fail_reset.store(true, Ordering::SeqCst);
    drop(old);
    until(|| pad.open.load(Ordering::SeqCst) == 0);
    pad.seen.store(0, Ordering::SeqCst);
    let new = reader(
        pads,
        StreamInfo {
            generation: 24,
            resuming: true,
            ..STREAM
        },
    );
    new.submit(state(0x1000, 1)).unwrap().wait().unwrap();
    until(|| pad.seen.load(Ordering::SeqCst) == 16);
    // Resume carries no hint, but re-opening must keep the application identity.
    assert_eq!(rx.recv_timeout(TIMEOUT).unwrap(), Model::DualShock);
    assert_eq!(pad.open.load(Ordering::SeqCst), 1);
    drop(new);
    scope.finish_with(|| Ok(()));
    until(|| pad.open.load(Ordering::SeqCst) == 0);
}

#[test]
fn disabled_stream_cannot_drive_a_prepared_controller() {
    let (pads, pad) = seat();
    let mut scope = ProviderScope::new(Logger::stderr(MODULE_ID));
    pads.preparation().application(&STREAM, &scope.context());
    let denied = reader(
        pads,
        StreamInfo {
            controller: false,
            ..STREAM
        },
    );
    denied.submit(state(0x2000, 1)).unwrap().wait().unwrap();
    assert!(denied.poll_feedback().unwrap().wait().unwrap().is_empty());
    drop(denied);
    scope.finish_with(|| Ok(()));
    until(|| pad.open.load(Ordering::SeqCst) == 0);
    assert_eq!(pad.seen.load(Ordering::SeqCst), 0);
}

#[test]
fn managed_models_are_bounded_and_preserve_explicit_choices() {
    for model in [Model::Xbox, Model::DualShock, Model::DualSense] {
        assert_eq!(Model::decode(model as u32).unwrap(), model);
    }
    for invalid in [0, 4, 0xffff, u32::MAX] {
        assert!(Model::decode(invalid).is_err());
    }
    for fallback in [Model::Xbox, Model::DualShock] {
        let select = |mode, family| Model::select(GamepadPreference { mode, family }, fallback);
        assert_eq!(select(GamepadMode::Auto, None), fallback);
        assert_eq!(
            select(GamepadMode::Auto, Some(GamepadFamily::PlayStation)),
            Model::DualShock
        );
        assert_eq!(
            select(GamepadMode::Auto, Some(GamepadFamily::Xbox)),
            Model::Xbox
        );
        assert_eq!(
            select(GamepadMode::XboxOne, Some(GamepadFamily::PlayStation)),
            Model::Xbox
        );
        assert_eq!(
            select(GamepadMode::DualSense, Some(GamepadFamily::Xbox)),
            Model::DualSense
        );
    }
}
