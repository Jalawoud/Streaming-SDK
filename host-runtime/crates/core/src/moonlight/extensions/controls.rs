//! User plans run on the existing input provider thread. No event or device
//! handle leaves the host. Client authorization still guards the endpoint.
use super::Bindings;
use streaming_host_sdk::{
    session::processing::InputPlan,
    stream::{FeedbackHooks, InputEvent, InputHooks},
};

impl Bindings {
    /// Installed inside the paired client's event permission check. The worker
    /// returns only a mask at PLAY. It cannot observe, inject or reroute input.
    #[cfg(any(target_os = "linux", windows))]
    pub(super) fn install_button_filter(&self, input: &mut InputHooks) {
        let Some(limits) = self
            .bound
            .as_ref()
            .and_then(|b| b.processing.filter.clone())
        else {
            return;
        };
        let Some(client) = self.client.as_ref().map(std::sync::Arc::downgrade) else {
            return;
        };
        input.push_named(
            "vibeshine.gamepad-filter",
            move |mut event, next, decision| {
                if let Some(slot) = event.controller_slot().filter(|&s| s < 16)
                    && client.upgrade().is_some_and(|c| {
                        c.live()
                            && c.controller_allowed()
                            && !c
                                .controller_observation_retired
                                .load(std::sync::atomic::Ordering::Acquire)
                    })
                {
                    for mask in limits.live().filter(|m| m.slots & (1 << slot) != 0) {
                        match &mut event {
                            InputEvent::GamepadState {
                                active_mask,
                                buttons,
                                ..
                            } if *active_mask & (1 << slot) != 0 => {
                                *buttons &= !mask.state_buttons;
                            }
                            InputEvent::GamepadButton {
                                usage,
                                pressed: true,
                                ..
                            } if (1..=32).contains(usage)
                                && mask.button_usages & (1 << (*usage - 1)) != 0 =>
                            {
                                // A release must still reach the provider even if the
                                // corresponding press predated this PLAY.
                                return decision.fulfill(Ok(()));
                            }
                            _ => {}
                        }
                    }
                }
                next.call(event)
            },
        );
    }

    pub(super) fn install_controls(&self, input: &mut InputHooks, feedback: &mut FeedbackHooks) {
        let Some(bound) = &self.bound else { return };
        // Pairing grants can expand without a provider reopen. Leave those
        // checks at wire admission and the existing device boundary.
        if let Some(pointer) = self.input_plan()
            && pointer.live().any(|p| p != InputPlan::IDENTITY)
        {
            // A reopen or resume creates new accumulators. Neither axis
            // shares subpixel motion with another provider or session.
            let mut remainder = [0; 2];
            let mut previous = None;
            let combine =
                |a: u16, b: u16| ((u32::from(a) * u32::from(b) + 50) / 100).clamp(1, 200) as u16;
            input.push_named("vibeshine.input-plan", move |mut event, next, _| {
                if let InputEvent::PointerMove { dx, dy } = &mut event
                    && let Some(percent) = pointer
                        .live()
                        .map(InputPlan::percentages)
                        .reduce(|[x, y], [a, b]| [combine(x, a), combine(y, b)])
                {
                    // Never carry fractional motion from a withdrawn sensitivity.
                    if previous.replace(percent) != Some(percent) {
                        remainder = [0; 2];
                    }
                    *dx = scale(*dx, percent[0], &mut remainder[0]);
                    *dy = scale(*dy, percent[1], &mut remainder[1]);
                }
                next.call(event)
            });
        }

        if !bound.info.controller {
            return;
        }
        use super::preferences::Field;
        let legacy = &bound.plan;
        let approvals = &bound.processing.preferences;
        let deadzone = legacy.stick_deadzone.unwrap_or_default();
        let left = legacy.invert_left_y.unwrap_or_default();
        let right = legacy.invert_right_y.unwrap_or_default();
        let rumble = legacy.rumble_percent.unwrap_or(100);
        let pcm = legacy.haptics_percent.unwrap_or(100);
        let gamepad = self
            .gamepad_plan()
            .filter(|_| self.client.as_ref().is_none_or(|c| c.controller_enabled));
        // Merge limits before transforming. A signed cap cannot amplify,
        // compound or cancel any existing v1 attenuation.
        let sticks = gamepad.clone().filter(|g| {
            g.live().any(|p| {
                p.deadzones() != [0; 2] || p.sticks() != [100; 2] || p.triggers() != [100; 2]
            })
        });
        if deadzone != 0 || left || right || sticks.is_some() {
            let approvals = approvals.clone();
            input.push_named("vibeshine.gamepad-plan", move |mut event, next, _| {
                if let InputEvent::GamepadState {
                    pad, active_mask, ..
                } = event
                {
                    let deadzone = if approvals.active(Field::Deadzone) {
                        deadzone
                    } else {
                        0
                    };
                    let threshold = sticks
                        .as_ref()
                        .into_iter()
                        .flat_map(|g| g.live())
                        .filter(|p| p.applies_to(pad) && active_mask & (1 << pad) != 0)
                        .fold([deadzone; 2], |[x, y], p| {
                            let [l, r] = p.deadzones();
                            [x.max(l), y.max(r)]
                        });
                    let [left_scale, right_scale, left_trigger, right_trigger] = sticks
                        .as_ref()
                        .into_iter()
                        .flat_map(|g| g.live())
                        .filter(|p| p.applies_to(pad) && active_mask & (1 << pad) != 0)
                        .fold([100; 4], |mut scales, p| {
                            let [left, right] = p.sticks();
                            let [lt, rt] = p.triggers();
                            for (dst, src) in scales.iter_mut().zip([left, right, lt, rt]) {
                                *dst = (*dst).min(src);
                            }
                            scales
                        });
                    event.adjust_stick_pair(
                        threshold,
                        left && approvals.active(Field::Left),
                        right && approvals.active(Field::Right),
                    );
                    if let InputEvent::GamepadState {
                        left_x,
                        left_y,
                        right_x,
                        right_y,
                        left_trigger: lt,
                        right_trigger: rt,
                        ..
                    } = &mut event
                    {
                        *left_x = scale_axis(*left_x, left_scale);
                        *left_y = scale_axis(*left_y, left_scale);
                        *right_x = scale_axis(*right_x, right_scale);
                        *right_y = scale_axis(*right_y, right_scale);
                        *lt = scale_trigger(*lt, left_trigger);
                        *rt = scale_trigger(*rt, right_trigger);
                    }
                }
                next.call(event)
            });
        }

        let limits = gamepad.filter(|g| {
            g.live().any(|p| {
                p.motors() != [100; 2] || p.haptics() != [100; 2] || p.swaps_feedback_channels()
            })
        });
        if rumble < 100 || pcm < 100 || limits.is_some() {
            let approvals = approvals.clone();
            feedback.push_named("vibeshine.gamepad-plan", move |(), next, _| {
                let mut messages = next.call(())?;
                // The permission may have been withdrawn while polling.
                for message in &mut messages {
                    let rumble = if approvals.active(Field::Rumble) {
                        rumble
                    } else {
                        100
                    };
                    let pcm = if approvals.active(Field::Haptics) {
                        pcm
                    } else {
                        100
                    };
                    let (motors, samples) = limits
                        .iter()
                        .flat_map(|g| g.live())
                        .filter(|p| p.applies_to(message.pad))
                        .fold(([rumble; 2], [pcm; 2]), |(r, h), p| {
                            let cap = |[a, b]: [u8; 2], [c, d]: [u8; 2]| [a.min(c), b.min(d)];
                            (cap(r, p.motors()), cap(h, p.haptics()))
                        });
                    if limits
                        .iter()
                        .flat_map(|g| g.live())
                        .any(|p| p.applies_to(message.pad) && p.swaps_feedback_channels())
                    {
                        match &mut message.effect {
                            streaming_host_sdk::stream::GamepadEffect::Rumble { low, high } => {
                                std::mem::swap(low, high);
                            }
                            streaming_host_sdk::stream::GamepadEffect::HapticsPcm(pcm) => {
                                for frame in pcm.as_chunks_mut::<4>().0 {
                                    frame.swap(0, 2);
                                    frame.swap(1, 3);
                                }
                            }
                            _ => {}
                        }
                    }
                    message.effect.attenuate_channels(motors, samples);
                }
                Ok(messages)
            });
        }
    }
}

// Keep hundredths of one count so repeated single-count motion is never
// permanently lost. Rust's signed remainder preserves direction across zero.
fn scale(delta: i32, percent: u16, remainder: &mut i64) -> i32 {
    let value = i64::from(delta) * i64::from(percent) + *remainder;
    *remainder = value % 100;
    (value / 100).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

fn scale_axis(value: i16, percent: u8) -> i16 {
    (i32::from(value) * i32::from(percent) / 100).clamp(i32::from(i16::MIN), i32::from(i16::MAX))
        as i16
}

fn scale_trigger(value: u8, percent: u8) -> u8 {
    (u16::from(value) * u16::from(percent) / 100).min(255) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::moonlight::{
        extensions::{Extensions, Leased, fixture::bind},
        input::{InputPacket, decode_for_client},
    };
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        time::Duration,
    };
    use streaming_host_sdk::{
        lifecycle::{
            ProviderScope,
            contract::{self, Fixture},
        },
        logging::Logger,
        outcome::Decision,
        session::{StreamHooks, StreamPlan, processing::GamepadPlan},
        stream::{
            GAMEPAD_HAPTICS_BYTES, GamepadEffect, GamepadFeedback, InputProvider, ProviderResult,
        },
    };
    use streaming_host_services::stream_layers::InputLayer;

    fn plans(mouse: InputPlan, pads: GamepadPlan) -> (Bindings, Arc<AtomicBool>, Arc<AtomicBool>) {
        struct Native;
        impl StreamHooks for Native {}
        let mut extensions = Extensions::default();
        Arc::make_mut(&mut extensions.native).push(super::super::StreamRegistration::trusted(
            Arc::new(Native),
            "builtin:controls.test",
            &[super::super::Callback::Input],
        ));
        let (mut bindings, _watch) = bind(&extensions, None);
        let bound = Arc::get_mut(bindings.bound.as_mut().unwrap()).unwrap();
        let (mouse, pointer_live) = Leased::for_test(mouse);
        let (pads, gamepad_live) = Leased::for_test(pads);
        bound.processing.input = Some(mouse);
        bound.processing.gamepad = Some(pads);
        (bindings, pointer_live, gamepad_live)
    }

    fn selected() -> GamepadPlan {
        GamepadPlan::new(1 << 2, 100, 50, 50).unwrap()
    }

    fn decode(kind: u32, data: &[u8]) -> InputEvent {
        let mut wire = (4 + data.len() as u32).to_be_bytes().to_vec();
        wire.extend(kind.to_le_bytes());
        wire.extend(data);
        let InputPacket::Event(event) = decode_for_client(&wire, None) else {
            panic!("expected Moonlight input")
        };
        event
    }

    fn report(pad: u8, mask: u16) -> InputEvent {
        let words = [
            0x1au16,
            pad.into(),
            mask,
            0x14,
            0x1009,
            0xff25,
            0x8000,
            0x7fff,
            0xffd6,
            17,
            0x9c,
            1,
            0x55,
        ];
        decode(
            0x0c,
            &words
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
    }

    fn rumble(pad: u8, low: u16) -> GamepadFeedback {
        GamepadFeedback {
            pad,
            effect: GamepadEffect::Rumble { low, high: low * 2 },
        }
    }

    fn batch(selected: u16, other: u16, sample: i16) -> Vec<GamepadFeedback> {
        let mut pcm = Box::new([0; GAMEPAD_HAPTICS_BYTES]);
        for frame in pcm.as_chunks_mut::<4>().0 {
            let [lo, hi] = sample.to_le_bytes();
            let [l, h] = (-sample).to_le_bytes();
            *frame = [lo, hi, l, h];
        }
        vec![
            rumble(2, selected),
            rumble(0, other),
            GamepadFeedback {
                pad: 2,
                effect: GamepadEffect::HapticsPcm(pcm),
            },
            GamepadFeedback {
                pad: 2,
                effect: GamepadEffect::Lightbar([1, 2, 3]),
            },
        ]
    }

    struct Device(mpsc::Sender<InputEvent>, Option<Arc<AtomicBool>>);
    impl InputProvider for Device {
        fn apply(&mut self, event: InputEvent, d: &mut Decision) -> ProviderResult<()> {
            self.0.send(event)?;
            d.fulfill(Ok(()))
        }

        fn poll_feedback(&mut self, d: &mut Decision) -> ProviderResult<Vec<GamepadFeedback>> {
            if let Some(gate) = self.1.take() {
                gate.store(false, Ordering::Release);
            }
            d.fulfill(Ok(batch(1000, 1000, -32000)))
        }
    }

    struct Route {
        device: Box<dyn InputProvider>,
        events: mpsc::Receiver<InputEvent>,
        _scope: ProviderScope,
    }

    impl Route {
        fn open(bindings: &Bindings, revoke_during_poll: Option<Arc<AtomicBool>>) -> Self {
            let scope =
                ProviderScope::new(Logger::new(|_| Err(std::io::ErrorKind::BrokenPipe.into())));
            let (apply, poll) = bindings.input(
                &scope.context(),
                #[cfg(windows)]
                None,
            );
            scope.started();
            let (tx, events) = mpsc::channel();
            let device = Box::new(poll.wrap(apply.wrap(Device(tx, revoke_during_poll))));
            Self {
                device,
                events,
                _scope: scope,
            }
        }
        fn submit(&mut self, event: InputEvent) -> Option<InputEvent> {
            let mut d = Decision::default();
            self.device.apply(event, &mut d).unwrap();
            d.validate().unwrap();
            let got = self.events.try_recv().ok();
            assert_eq!(got.is_some(), d == Decision::fulfilled());
            assert!(self.events.try_recv().is_err());
            got
        }
        fn feedback(&mut self) -> Vec<GamepadFeedback> {
            let mut d = Decision::default();
            let messages = self.device.poll_feedback(&mut d).unwrap();
            assert_eq!(d, Decision::fulfilled());
            messages
        }
    }

    #[test]
    fn identity_and_disabled_controllers_do_not_add_hooks() {
        let (mut b, _, _) = plans(InputPlan::IDENTITY, GamepadPlan::IDENTITY);
        for _ in 0..2 {
            let (mut input, mut poll) = (InputHooks::default(), FeedbackHooks::default());
            b.install_controls(&mut input, &mut poll);
            assert!(input.is_empty() && poll.is_empty());
            let bound = Arc::get_mut(b.bound.as_mut().unwrap()).unwrap();
            bound.info.controller = false;
            bound.processing.gamepad = Some(Leased::for_test(selected()).0);
        }
    }

    #[test]
    fn fractional_motion_belongs_to_one_provider_and_stops_on_revocation() {
        use InputEvent::PointerMove;
        let (b, mouse, _) = plans(InputPlan::new(75).unwrap(), selected());
        let mut first = Route::open(&b, None);
        let small = decode(7, &[0, 1, 255, 255]);
        for n in [0, 1, 1, 1, 0] {
            assert_eq!(first.submit(small), Some(PointerMove { dx: n, dy: -n }));
        }
        for event in [
            decode(8, &[3]),
            decode(4, &[0, 0x41, 0x80, 0, 0, 0]),
            decode(10, &[0, 120, 0, 120, 0, 0]),
            PointerMove { dx: 0, dy: 0 },
        ] {
            assert_eq!(first.submit(event), Some(event));
        }
        let mut reopened = Route::open(&b, None);
        assert_eq!(reopened.submit(small), Some(PointerMove { dx: 0, dy: 0 }));
        assert_eq!(first.submit(small), Some(small));
        mouse.store(false, Ordering::Release);
        let full = PointerMove { dx: 4, dy: -4 };
        assert_eq!(first.submit(full), Some(full));
        assert_eq!(reopened.submit(full), Some(full));
        assert_eq!(first.feedback(), batch(500, 1000, -16000));
        let (fast, _, _) = plans(InputPlan::new(200).unwrap(), GamepadPlan::IDENTITY);
        let limit = PointerMove {
            dx: i32::MAX,
            dy: i32::MIN,
        };
        assert_eq!(Route::open(&fast, None).submit(limit), Some(limit));
    }

    #[test]
    fn local_slots_do_not_compound_v1_or_affect_another_session() {
        let (mut b, _, gamepad) = plans(InputPlan::new(75).unwrap(), selected());
        Arc::get_mut(b.bound.as_mut().unwrap()).unwrap().plan = StreamPlan {
            stick_deadzone: Some(20),
            invert_left_y: Some(true),
            rumble_percent: Some(80),
            haptics_percent: Some(25),
            ..Default::default()
        };
        let mut first = Route::open(&b, None);
        let mut second = Route::open(&plans(InputPlan::IDENTITY, selected()).0, None);
        let expected = |pad, active_mask, right_x| InputEvent::GamepadState {
            pad,
            active_mask,
            buttons: 0x11009,
            left_trigger: 37,
            right_trigger: 255,
            left_x: i16::MIN,
            left_y: -32767,
            right_x,
            right_y: 0,
        };
        assert_eq!(first.submit(report(2, 5)), Some(expected(2, 5, 0)));
        assert_eq!(first.submit(report(0, 5)), Some(expected(0, 5, -42)));
        assert_eq!(first.submit(report(2, 1)), Some(expected(2, 1, -42)));
        let arrival = InputEvent::GamepadArrival { pad: 2 };
        assert_eq!(first.submit(arrival), Some(arrival));
        assert_eq!(first.feedback(), batch(500, 800, -8000));
        let mut losing = Route::open(&b, Some(gamepad));
        assert_eq!(losing.feedback(), batch(800, 800, -8000));
        assert_eq!(first.submit(report(2, 5)), Some(expected(2, 5, -42)));
        assert_eq!(first.feedback(), batch(800, 800, -8000));
        assert_eq!(
            first.submit(decode(7, &[0, 4, 0, 8])),
            Some(InputEvent::PointerMove { dx: 3, dy: 6 })
        );
        assert_eq!(second.feedback(), batch(500, 1000, -16000));
        assert!(matches!(
            second.submit(report(2, 5)),
            Some(InputEvent::GamepadState {
                right_x: 0,
                left_y: 32767,
                ..
            })
        ));
    }

    #[test]
    fn analog_and_feedback_channel_controls_are_limited_to_selected_slots() {
        let plan = GamepadPlan::new(1 << 2, 0, 100, 100)
            .unwrap()
            .analog([50, 100], [0, 50], true)
            .unwrap();
        assert_eq!(plan.sticks(), [50, 100]);
        let (b, _, _) = plans(InputPlan::IDENTITY, plan);
        let mut route = Route::open(&b, None);
        assert_eq!(
            route.submit(report(2, 5)),
            Some(InputEvent::GamepadState {
                pad: 2,
                active_mask: 5,
                buttons: 0x11009,
                left_trigger: 0,
                right_trigger: 127,
                left_x: -16384,
                left_y: 16383,
                right_x: -42,
                right_y: 17,
            })
        );
        assert_eq!(route.submit(report(0, 5)), Some(report(0, 5)));
        let feedback = route.feedback();
        assert_eq!(
            feedback[0],
            GamepadFeedback {
                pad: 2,
                effect: GamepadEffect::Rumble {
                    low: 2000,
                    high: 1000,
                },
            }
        );
        assert_eq!(feedback[1], rumble(0, 1000));
        let GamepadEffect::HapticsPcm(pcm) = &feedback[2].effect else {
            panic!("expected haptic PCM")
        };
        assert_eq!(i16::from_le_bytes([pcm[0], pcm[1]]), 32000);
        assert_eq!(i16::from_le_bytes([pcm[2], pcm[3]]), -32000);
        assert!(
            GamepadPlan::IDENTITY
                .analog([101, 100], [100, 100], false)
                .is_none()
        );
        assert!(
            GamepadPlan::IDENTITY
                .analog([100, 100], [100, 101], false)
                .is_none()
        );

        let (revocable, _, gate) = plans(InputPlan::IDENTITY, plan);
        let mut revoked = Route::open(&revocable, Some(gate));
        revoked.feedback();
        assert_eq!(revoked.submit(report(2, 5)), Some(report(2, 5)));
        assert_eq!(revoked.feedback(), batch(1000, 1000, -32000));
    }

    #[test]
    fn device_permission_still_controls_live_input_and_feedback() {
        use crate::client::{
            access::{CONTROLLER, Grants, KEYBOARD, MOUSE, VIEW},
            stream::Session,
        };
        use streaming_host_sdk::client::Signal;
        let (_db, pairing) = crate::tests::moonlight_pairing_fixture();
        let cert = b"processed-input";
        pairing.host.trust(cert, None).unwrap();
        let client = pairing.client(Some(cert), Signal::Ordinary).unwrap();
        let mut session = Session::new(client, Arc::new(AtomicBool::new(false)));
        session.controller_enabled = false;
        session.input_only = true;
        session.connected.store(true, Ordering::Release);
        session.update(Grants(VIEW | KEYBOARD));
        let (mut b, _, _) = plans(InputPlan::new(75).unwrap(), selected());
        let session = Arc::new(session);
        b.client = Some(session.clone());
        let mut route = Route::open(&b, None);
        let event = decode(7, &[0, 4, 0, 8]);
        assert_eq!(route.submit(event), None);
        session.update(Grants(VIEW | MOUSE | KEYBOARD | CONTROLLER));
        assert_eq!(
            route.submit(event),
            Some(InputEvent::PointerMove { dx: 3, dy: 6 })
        );
        assert_eq!(route.submit(report(2, 5)), None);
        assert!(route.feedback().is_empty());
        session.update(Grants(VIEW | KEYBOARD));
        assert_eq!(route.submit(event), None);
        session.cancelled.store(true, Ordering::Release);
        session.update(Grants(VIEW | MOUSE));
        assert_eq!(route.submit(event), None);
    }

    #[test]
    fn control_provider_lifecycle() {
        struct Endpoint(Fixture);
        impl InputProvider for Endpoint {
            fn cleanup(&mut self) -> streaming_host_sdk::lifecycle::CleanupResult {
                self.0.cleanup()
            }
            fn apply(&mut self, event: InputEvent, d: &mut Decision) -> ProviderResult<()> {
                assert_eq!(event, InputEvent::PointerMove { dx: 3, dy: 6 });
                self.0.operate()?;
                d.fulfill(Ok(()))
            }
            fn poll_feedback(&mut self, d: &mut Decision) -> ProviderResult<Vec<GamepadFeedback>> {
                self.0.operate()?;
                d.fulfill(Ok(vec![rumble(2, 1000)]))
            }
        }
        let (b, _, _) = plans(InputPlan::new(75).unwrap(), selected());
        for feedback in [false, true] {
            contract::verify(Duration::from_millis(500), |fixture| {
                let b = b.clone();
                let layer = InputLayer::start_with_context(fixture.logger(), move |ctx| {
                    let (apply, poll) = b.input(
                        &ctx,
                        #[cfg(windows)]
                        None,
                    );
                    fixture.prepare_with_cleanup_hook(&ctx)?;
                    fixture.start()?;
                    Ok(poll.wrap(apply.wrap(Endpoint(fixture))))
                })
                .map_err(|err| err.to_string())?;
                if feedback {
                    let messages = layer
                        .poll_feedback()
                        .and_then(|r| r.wait())
                        .map_err(|err| err.to_string())?;
                    assert_eq!(messages, [rumble(2, 500)]);
                } else {
                    layer
                        .submit(decode(7, &[0, 4, 0, 8]))
                        .and_then(|r| r.wait())
                        .map_err(|err| err.to_string())?;
                }
                Ok(())
            });
        }
    }

    #[test]
    fn control_provider_outcomes() {
        use streaming_host_sdk::{
            logging::{Diagnostic, FailureAction, Warning},
            outcome::contract::{self as outcomes, Effect, InvalidEffects, Scenario},
        };

        struct Script {
            steps: mpsc::Receiver<Scenario>,
            applied: mpsc::Sender<Option<u16>>,
            logger: Logger,
        }
        impl Script {
            fn step(&self, d: &mut Decision) -> ProviderResult<Option<u16>> {
                let scenario = self.steps.recv()?;
                let explain = |reason, action| {
                    Decision::explained(
                        &self.logger,
                        Warning::new(
                            "Controller route changed",
                            reason,
                            "Controller uses a fallback or returns the provider error",
                        )
                        .for_operation("controller.test", action),
                    )
                };
                match scenario {
                    Scenario::Fulfilled | Scenario::Recovery => d.fulfill(Ok(Some(1000))),
                    Scenario::Idle => d.fulfill(Ok(None)),
                    Scenario::ExplainedFallback | Scenario::UnexplainedFallback => {
                        let reason = if scenario == Scenario::ExplainedFallback {
                            "Device unavailable"
                        } else {
                            ""
                        };
                        *d = explain(reason, FailureAction::UseFallback);
                        Ok(Some(2000))
                    }
                    Scenario::Unanswered => Ok(Some(1000)),
                    Scenario::Failed | Scenario::ContradictoryDisposition => {
                        *d = explain("No device remains", FailureAction::FailOperation);
                        if scenario == Scenario::Failed {
                            Err("provider failed".into())
                        } else {
                            Ok(Some(1000))
                        }
                    }
                }
            }
        }
        impl InputProvider for Script {
            fn apply(&mut self, event: InputEvent, d: &mut Decision) -> ProviderResult<()> {
                assert!(matches!(
                    event,
                    InputEvent::GamepadState {
                        pad: 2,
                        right_x: 0,
                        ..
                    }
                ));
                self.applied.send(self.step(d)?)?;
                Ok(())
            }
            fn poll_feedback(&mut self, d: &mut Decision) -> ProviderResult<Vec<GamepadFeedback>> {
                Ok(self
                    .step(d)?
                    .map(|low| rumble(2, low))
                    .into_iter()
                    .collect())
            }
        }
        let (tx, warnings) = mpsc::channel();
        let logger = Logger::with_diagnostics(move |event| {
            if let Diagnostic::Warning(w) = event {
                tx.send(w.clone()).unwrap();
            }
            Err(std::io::ErrorKind::BrokenPipe.into())
        });
        let (send, steps) = mpsc::channel();
        let (applied, events) = mpsc::channel();
        let (b, _, _) = plans(InputPlan::new(75).unwrap(), selected());
        let layer = InputLayer::start_with_context(logger.clone(), move |ctx| {
            let (apply, poll) = b.input(
                &ctx,
                #[cfg(windows)]
                None,
            );
            Ok(poll.wrap(apply.wrap(Script {
                steps,
                applied,
                logger,
            })))
        })
        .unwrap();
        for feedback in [false, true] {
            let invalid = if feedback {
                InvalidEffects {
                    unanswered: Effect::Delivered,
                    unexplained_fallback: Effect::Fallback,
                    contradictory_disposition: Effect::Delivered,
                }
            } else {
                InvalidEffects::default()
            };
            outcomes::verify_with_invalid_effects(invalid, |case| {
                send.send(case).unwrap();
                let result = if feedback {
                    layer.poll_feedback().unwrap().wait().map(|messages| {
                        match messages.as_slice() {
                            [] => None,
                            [message] if message == &rumble(2, 500) => Some(1000),
                            [message] if message == &rumble(2, 1000) => Some(2000),
                            _ => panic!("unexpected feedback"),
                        }
                    })
                } else {
                    let result = layer.submit(report(2, 5)).unwrap().wait();
                    let applied = events.try_recv().ok().flatten();
                    result.map(|()| applied)
                };
                let effect = match result {
                    Err(_) => Effect::Failed,
                    Ok(None) => Effect::Idle,
                    Ok(Some(1000)) => Effect::Delivered,
                    Ok(Some(2000)) => Effect::Fallback,
                    _ => panic!("unexpected controller result"),
                };
                let operation = if feedback {
                    "input.feedback"
                } else {
                    "input.apply"
                };
                let violation = warnings.try_iter().any(|w| {
                    w.operation == operation
                        && w.warning == "Plugin operation outcome violated its contract"
                });
                (effect, violation)
            });
        }
    }
}
