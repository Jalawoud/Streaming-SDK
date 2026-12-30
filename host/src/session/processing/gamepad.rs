//! Per-slot controller limits. Slots are local to the authorized stream.

/// Apply a deadzone to complete stick reports and cap feedback amplitudes.
/// These limits combine with existing limits using the larger deadzone and
/// smaller amplitude. They cannot remap a button, move a slot or attach a pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(try_from = "Wire")
)]
pub struct GamepadPlan(Wire);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields)
)]
struct Wire {
    slots: u16,
    stick_deadzone: u16,
    rumble_percent: u8,
    haptics_percent: u8,
    #[cfg_attr(feature = "json", serde(skip_serializing_if = "Option::is_none"))]
    right_deadzone: Option<u16>,
    #[cfg_attr(feature = "json", serde(skip_serializing_if = "Option::is_none"))]
    high_percent: Option<u8>,
    #[cfg_attr(feature = "json", serde(skip_serializing_if = "Option::is_none"))]
    right_haptics_percent: Option<u8>,
    #[cfg_attr(feature = "json", serde(skip_serializing_if = "Option::is_none"))]
    left_stick_percent: Option<u8>,
    #[cfg_attr(feature = "json", serde(skip_serializing_if = "Option::is_none"))]
    right_stick_percent: Option<u8>,
    #[cfg_attr(feature = "json", serde(skip_serializing_if = "Option::is_none"))]
    left_trigger_percent: Option<u8>,
    #[cfg_attr(feature = "json", serde(skip_serializing_if = "Option::is_none"))]
    right_trigger_percent: Option<u8>,
    #[cfg_attr(feature = "json", serde(skip_serializing_if = "Option::is_none"))]
    swap_feedback_channels: Option<bool>,
}

impl GamepadPlan {
    pub const IDENTITY: Self = Self(Wire {
        slots: u16::MAX,
        stick_deadzone: 0,
        rumble_percent: 100,
        haptics_percent: 100,
        right_deadzone: None,
        high_percent: None,
        right_haptics_percent: None,
        left_stick_percent: None,
        right_stick_percent: None,
        left_trigger_percent: None,
        right_trigger_percent: None,
        swap_feedback_channels: None,
    });

    /// Bit n selects client slot n (0..=15) within this stream. At least one
    /// slot must be selected. Limits use unsigned stick magnitude (0..=32767)
    /// and independent percentages (0..=100) for rumble and stereo haptics.
    pub fn new(
        slots: u16,
        stick_deadzone: u16,
        rumble_percent: u8,
        haptics_percent: u8,
    ) -> Option<Self> {
        Self::try_from(Wire {
            slots,
            stick_deadzone,
            rumble_percent,
            haptics_percent,
            left_stick_percent: None,
            right_stick_percent: None,
            left_trigger_percent: None,
            right_trigger_percent: None,
            swap_feedback_channels: None,
            ..Self::IDENTITY.0
        })
        .ok()
    }

    /// Independent left/right sticks, low/high motors, and left/right PCM.
    pub fn channels(
        slots: u16,
        deadzones: [u16; 2],
        motors: [u8; 2],
        pcm: [u8; 2],
    ) -> Option<Self> {
        Self::try_from(Wire {
            slots,
            stick_deadzone: deadzones[0],
            rumble_percent: motors[0],
            haptics_percent: pcm[0],
            right_deadzone: (deadzones[0] != deadzones[1]).then_some(deadzones[1]),
            high_percent: (motors[0] != motors[1]).then_some(motors[1]),
            right_haptics_percent: (pcm[0] != pcm[1]).then_some(pcm[1]),
            ..Self::IDENTITY.0
        })
        .ok()
    }

    pub fn deadzones(self) -> [u16; 2] {
        [
            self.0.stick_deadzone,
            self.0.right_deadzone.unwrap_or(self.0.stick_deadzone),
        ]
    }

    pub fn motors(self) -> [u8; 2] {
        [
            self.0.rumble_percent,
            self.0.high_percent.unwrap_or(self.0.rumble_percent),
        ]
    }

    pub fn haptics(self) -> [u8; 2] {
        [
            self.0.haptics_percent,
            self.0
                .right_haptics_percent
                .unwrap_or(self.0.haptics_percent),
        ]
    }

    /// Independent attenuation for each player's left and right stick.
    /// Values are limited to 0..=100 percent; omitted values preserve input.
    pub fn sticks(self) -> [u8; 2] {
        [
            self.0.left_stick_percent.unwrap_or(100),
            self.0.right_stick_percent.unwrap_or(100),
        ]
    }

    /// Independent trigger attenuation for each selected player slot.
    pub fn triggers(self) -> [u8; 2] {
        [
            self.0.left_trigger_percent.unwrap_or(100),
            self.0.right_trigger_percent.unwrap_or(100),
        ]
    }

    pub fn swaps_feedback_channels(self) -> bool {
        self.0.swap_feedback_channels.unwrap_or(false)
    }

    /// Add bounded analog input and optional low/high feedback-channel control.
    pub fn analog(
        mut self,
        sticks: [u8; 2],
        triggers: [u8; 2],
        swap_feedback_channels: bool,
    ) -> Option<Self> {
        if sticks.into_iter().chain(triggers).any(|v| v > 100) {
            return None;
        }
        self.0.left_stick_percent = (sticks[0] != 100).then_some(sticks[0]);
        self.0.right_stick_percent = (sticks[1] != 100).then_some(sticks[1]);
        self.0.left_trigger_percent = (triggers[0] != 100).then_some(triggers[0]);
        self.0.right_trigger_percent = (triggers[1] != 100).then_some(triggers[1]);
        self.0.swap_feedback_channels = swap_feedback_channels.then_some(true);
        Some(self)
    }

    pub fn slots(self) -> u16 {
        self.0.slots
    }

    pub fn applies_to(self, pad: u8) -> bool {
        pad < 16 && self.0.slots & (1 << pad) != 0
    }

    pub fn stick_deadzone(self) -> u16 {
        self.0.stick_deadzone
    }

    pub fn rumble_percent(self) -> u8 {
        self.0.rumble_percent
    }

    pub fn haptics_percent(self) -> u8 {
        self.0.haptics_percent
    }
}

impl Default for GamepadPlan {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl TryFrom<Wire> for GamepadPlan {
    type Error = &'static str;

    fn try_from(wire: Wire) -> Result<Self, Self::Error> {
        if wire.slots == 0 {
            Err("The controller plan must select a client slot")
        } else if wire.stick_deadzone > 32767 || wire.right_deadzone.is_some_and(|v| v > 32767) {
            Err("The controller deadzone exceeds 32767")
        } else if wire.rumble_percent > 100
            || wire.haptics_percent > 100
            || wire.high_percent.is_some_and(|v| v > 100)
            || wire.right_haptics_percent.is_some_and(|v| v > 100)
            || wire.left_stick_percent.is_some_and(|v| v > 100)
            || wire.right_stick_percent.is_some_and(|v| v > 100)
            || wire.left_trigger_percent.is_some_and(|v| v > 100)
            || wire.right_trigger_percent.is_some_and(|v| v > 100)
        {
            Err("Controller analog attenuation exceeds 100 percent")
        } else {
            Ok(Self(wire))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controller_slot_and_limits_are_bounded() {
        let plan = GamepadPlan::new(0x8001, 32767, 0, 100).unwrap();
        assert!(plan.applies_to(0) && plan.applies_to(15));
        for pad in [1, 14, 16, u8::MAX] {
            assert!(!plan.applies_to(pad));
        }
        assert!(GamepadPlan::new(0, 0, 100, 100).is_none());
        assert!(GamepadPlan::new(1, 32768, 100, 100).is_none());
        assert!(GamepadPlan::new(1, 0, 101, 100).is_none());
        assert!(GamepadPlan::new(1, 0, 100, 101).is_none());
        assert!(
            GamepadPlan::IDENTITY
                .analog([0, 100], [50, 100], true)
                .is_some()
        );
        assert!(
            GamepadPlan::IDENTITY
                .analog([0, 101], [50, 100], true)
                .is_none()
        );
    }

    #[cfg(feature = "json")]
    #[test]
    fn strict_gamepad_wire_format() {
        let plan = GamepadPlan::new(8, 2400, 60, 50).unwrap();
        let json = serde_json::to_value(plan).unwrap();
        assert_eq!(
            serde_json::from_value::<GamepadPlan>(json.clone()).unwrap(),
            plan
        );
        for (field, invalid) in [
            ("slots", 0),
            ("slots", 65536),
            ("stick_deadzone", 32768),
            ("rumble_percent", 101),
            ("haptics_percent", 101),
            ("provider", 2),
            ("high_percent", 101),
            ("right_haptics_percent", 101),
            ("right_deadzone", 32768),
            ("left_stick_percent", 101),
            ("right_stick_percent", 101),
            ("left_trigger_percent", 101),
            ("right_trigger_percent", 101),
        ] {
            let mut body = json.clone();
            body[field] = invalid.into();
            assert!(
                serde_json::from_value::<GamepadPlan>(body).is_err(),
                "{field}"
            );
        }
        // Existing plans remain valid: newly added fields are optional and
        // default to transparent input, unchanged feedback channels.
        let legacy = r#"{"slots":4,"stick_deadzone":0,"rumble_percent":100,"haptics_percent":100}"#;
        let parsed: GamepadPlan = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.sticks(), [100; 2]);
        assert_eq!(parsed.triggers(), [100; 2]);
        assert!(!parsed.swaps_feedback_channels());
    }
}
