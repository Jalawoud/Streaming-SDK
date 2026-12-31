//! A neutral controller lives with the authorized application, including pause.
//! A desktop with no application acquires its pad on the first input report.
use super::*;
use std::time::{Duration, Instant};
use streaming_host_services::retained_gamepad::{Backend, SinglePlayer};

use streaming_host_sdk::stream::{GamepadMode, GamepadPreference};

// The broker accepts a closed set of model hints, not driver commands or
// device identifiers. Code 1 is the original worker's Xbox activation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum Model {
    Xbox = 1,
    DualShock = 2,
    DualSense = 3,
}

impl Model {
    pub(crate) fn select(hint: GamepadPreference, default: Self) -> Self {
        match hint.mode {
            GamepadMode::DualSense => Self::DualSense,
            GamepadMode::DualShock4 => Self::DualShock,
            GamepadMode::Xbox360 | GamepadMode::XboxOne => Self::Xbox,
            _ => match hint.family {
                Some(GamepadFamily::PlayStation) => Self::DualShock,
                Some(GamepadFamily::Xbox) => Self::Xbox,
                _ => default,
            },
        }
    }
    pub(crate) fn decode(value: u32) -> Result<Self, Fault> {
        match value {
            1 => Ok(Self::Xbox),
            2 => Ok(Self::DualShock),
            3 => Ok(Self::DualSense),
            _ => Err("Unknown managed controller model".into()),
        }
    }
}

pub(super) trait Channel: Send + Sync {
    fn model(&self) -> Model {
        Model::Xbox
    }
    fn publish(&self, report: &[u8; 12]) -> Result<(), Fault>;
    fn motors(&self) -> Result<[u16; 2], Fault>;
    fn reset(&self) -> Result<(), Fault> {
        self.publish(&[0; 12])
    }
}

#[derive(Clone)]
pub struct PrivatePads(SinglePlayer);
pub struct Prepare(SinglePlayer);

impl PrivatePads {
    pub(super) fn new(
        open: impl Fn() -> Result<Box<dyn Channel>, Fault> + Send + Sync + 'static,
    ) -> Self {
        Self::with_preference(move |_| open())
    }
    pub(super) fn with_preference(
        open: impl Fn(GamepadPreference) -> Result<Box<dyn Channel>, Fault> + Send + Sync + 'static,
    ) -> Self {
        Self(SinglePlayer::new(MODULE_ID, move |ctx| {
            let device = open(ctx.gamepad()).map_err(|fault| {
                let _ = degraded(ctx.logger(), fault, "The private controller could not open");
                fault.0
            })?;
            Ok(Device {
                device,
                logger: ctx.logger().clone(),
                snapshot: Snapshot::default(),
                rumble: true,
                motors: [0; 2],
                next_edge: Instant::now(),
                limited: None,
            })
        }))
    }
    pub fn preparation(&self) -> Prepare {
        Prepare(self.0.clone())
    }
}
// Keep the application and input registrations separate: only the latter
// runs inside the host's live controller permission check.
impl StreamHooks for Prepare {
    fn application(&self, info: &StreamInfo, ctx: &ProviderContext) {
        self.0.application(info, ctx)
    }
}
impl StreamHooks for PrivatePads {
    fn input(
        &self,
        info: &StreamInfo,
        ctx: &ProviderContext,
        input: &mut InputHooks,
        feedback: &mut FeedbackHooks,
    ) {
        self.0.input(info, ctx, input, feedback)
    }
}

// The fixed-width button and axis report is independent of the HID identity.
struct Device {
    device: Box<dyn Channel>,
    logger: Logger,
    snapshot: Snapshot,
    rumble: bool,
    motors: [u16; 2],
    next_edge: Instant,
    limited: Option<Decision>,
}
impl Backend for Device {
    fn attach(&mut self) -> Decision {
        self.rumble = true;
        self.limited = None;
        self.motors = self.device.motors().unwrap_or_default();
        Decision::fulfilled()
    }
    fn apply(&mut self, event: InputEvent) -> Decision {
        match event {
            InputEvent::GamepadArrival { .. } => return Decision::fulfilled(),
            InputEvent::GamepadConnected {
                capabilities,
                family,
                ..
            } => {
                self.rumble = capabilities.rumble;
                let matches = match self.device.model() {
                    Model::Xbox => family == GamepadFamily::Xbox,
                    Model::DualShock | Model::DualSense => family == GamepadFamily::PlayStation,
                };
                if (matches || family == GamepadFamily::Unknown) && !capabilities.pcm_haptics {
                    return Decision::fulfilled();
                }
            }
            _ => {
                if let Ok(Some(snapshot)) = self.snapshot.updated(event) {
                    // The channel holds one report. Let a 60 Hz reader observe
                    // a short tap before overwriting it with its release.
                    let edge = snapshot.buttons != self.snapshot.buttons;
                    if edge && self.next_edge > Instant::now() {
                        std::thread::sleep(
                            self.next_edge.saturating_duration_since(Instant::now()),
                        );
                    }
                    if let Err(fault) = self.device.publish(&report(snapshot)) {
                        return degraded(
                            &self.logger,
                            fault,
                            "The private controller report was not delivered",
                        );
                    }
                    if edge {
                        self.next_edge = Instant::now() + Duration::from_millis(17);
                    }
                    self.snapshot = snapshot;
                    if snapshot.buttons & !0x0030_f7ff == 0 {
                        return Decision::fulfilled();
                    }
                }
            }
        }
        self.limited
            .get_or_insert_with(|| {
                degraded(
                    &self.logger,
                    "The private controller supports standard buttons, sticks, triggers and rumble",
                    "Unsupported features are skipped; standard controls remain available",
                )
            })
            .clone()
    }
    fn feedback(&mut self, decision: &mut Decision) -> Vec<GamepadFeedback> {
        match self.device.motors() {
            Ok([low, high]) if self.rumble && self.motors != [low, high] => {
                self.motors = [low, high];
                decision.fulfill(vec![GamepadFeedback {
                    pad: 0,
                    effect: GamepadEffect::Rumble { low, high },
                }])
            }
            Ok(_) => decision.fulfill(Vec::new()),
            Err(fault) => {
                *decision = degraded(&self.logger, fault, "The controller cannot report rumble");
                Vec::new()
            }
        }
    }
    fn park(&mut self) -> Decision {
        self.snapshot = Snapshot::default();
        self.next_edge = Instant::now();
        match self.device.reset() {
            Ok(()) => Decision::fulfilled(),
            Err(fault) => degraded(
                &self.logger,
                fault,
                "The controller could not reset and will be reopened",
            ),
        }
    }
}

fn report(state: Snapshot) -> [u8; 12] {
    let mut bytes = [0; 12];
    bytes[..2].copy_from_slice(&((state.buttons & 0xf3ff) as u16).to_le_bytes());
    bytes[2] = state.lt;
    bytes[3] = state.rt;
    for (dest, value) in bytes[4..]
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip([state.x, state.y, state.rx, state.ry])
    {
        dest.copy_from_slice(&value.to_le_bytes());
    }
    bytes
}
